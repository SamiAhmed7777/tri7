//! BIP174 PSBT (v0) for Triangles.
//!
//! Triangles has no segwit, so a PSBT here carries only the non-witness
//! fields: PSBT_GLOBAL_UNSIGNED_TX (the TRI transaction WITH its nTime field),
//! PSBT_IN_NON_WITNESS_UTXO, PSBT_IN_PARTIAL_SIG, PSBT_IN_SIGHASH_TYPE,
//! PSBT_IN_REDEEM_SCRIPT, PSBT_IN_FINAL_SCRIPTSIG, PSBT_OUT_REDEEM_SCRIPT.
//! Unknown key/value pairs from other tools are preserved verbatim.
//!
//! The module is pure (no I/O, no wallet access): RPC handlers pass the
//! wallet key view and a prevout-script lookup closure in.
use crate::address;
use crate::legacy::Tx;
use crate::multisig;
use crate::p2p::{hex_decode, internal_to_display};
use crate::rawtx::to_hex;
use crate::spend;
use serde_json::{json, Value};

pub const MAGIC: [u8; 5] = [0x70, 0x73, 0x62, 0x74, 0xff];

const PSBT_GLOBAL_UNSIGNED_TX: u8 = 0x00;

const PSBT_IN_NON_WITNESS_UTXO: u8 = 0x00;
const PSBT_IN_PARTIAL_SIG: u8 = 0x02;
const PSBT_IN_SIGHASH_TYPE: u8 = 0x03;
const PSBT_IN_REDEEM_SCRIPT: u8 = 0x04;
const PSBT_IN_FINAL_SCRIPTSIG: u8 = 0x07;

const PSBT_OUT_REDEEM_SCRIPT: u8 = 0x00;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PsbtInput {
    pub non_witness_utxo: Option<Vec<u8>>,
    pub partial_sigs: Vec<(Vec<u8>, Vec<u8>)>,
    pub sighash_type: Option<u32>,
    pub redeem_script: Option<Vec<u8>>,
    pub final_scriptsig: Option<Vec<u8>>,
    pub unknown: Vec<(Vec<u8>, Vec<u8>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PsbtOutput {
    pub redeem_script: Option<Vec<u8>>,
    pub unknown: Vec<(Vec<u8>, Vec<u8>)>,
}

#[derive(Clone, Debug)]
pub struct Psbt {
    pub unsigned_tx: Tx,
    pub inputs: Vec<PsbtInput>,
    pub outputs: Vec<PsbtOutput>,
    pub unknown_global: Vec<(Vec<u8>, Vec<u8>)>,
}

// ---------------------------------------------------------------------------
// byte codec
// ---------------------------------------------------------------------------

fn read_compact(r: &mut crate::legacy::Reader) -> Result<u64, String> {
    r.compact_size()
}

fn write_compact(out: &mut Vec<u8>, v: u64) {
    if v < 0xfd {
        out.push(v as u8);
    } else if v <= 0xffff {
        out.push(0xfd);
        out.extend_from_slice(&(v as u16).to_le_bytes());
    } else if v <= 0xffff_ffff {
        out.push(0xfe);
        out.extend_from_slice(&(v as u32).to_le_bytes());
    } else {
        out.push(0xff);
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn write_kv(out: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    write_compact(out, key.len() as u64);
    out.extend_from_slice(key);
    write_compact(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn read_map(
    r: &mut crate::legacy::Reader,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>, String> {
    let mut entries = Vec::new();
    loop {
        let key_len = read_compact(r)?;
        if key_len == 0 {
            break;
        }
        let key = r.take(key_len as usize)?.to_vec();
        let val_len = read_compact(r)?;
        let value = r.take(val_len as usize)?.to_vec();
        entries.push((key, value));
    }
    Ok(entries)
}

pub fn from_bytes(raw: &[u8]) -> Result<Psbt, String> {
    if raw.len() < MAGIC.len() || raw[..5] != MAGIC {
        return Err("not a PSBT (bad magic 70736274ff)".into());
    }
    let mut r = crate::legacy::Reader::new(&raw[5..]);

    let global = read_map(&mut r)?;
    let mut unsigned_tx: Option<Tx> = None;
    let mut unknown_global = Vec::new();
    for (key, value) in global {
        if key == [PSBT_GLOBAL_UNSIGNED_TX] {
            if unsigned_tx.is_some() {
                return Err("PSBT has more than one unsigned tx".into());
            }
            let mut tr = crate::legacy::Reader::new(&value);
            let tx = Tx::read(&mut tr)?;
            tr.expect_done().map_err(|e| format!("unsigned tx trailing bytes: {e}"))?;
            unsigned_tx = Some(tx);
        } else {
            unknown_global.push((key, value));
        }
    }
    let unsigned_tx = unsigned_tx.ok_or("PSBT missing PSBT_GLOBAL_UNSIGNED_TX")?;

    let mut inputs = Vec::with_capacity(unsigned_tx.vin.len());
    for i in 0..unsigned_tx.vin.len() {
        let entries = read_map(&mut r)?;
        let mut input = PsbtInput::default();
        for (key, value) in entries {
            match key[0] {
                PSBT_IN_NON_WITNESS_UTXO if key.len() == 1 => {
                    input.non_witness_utxo = Some(value)
                }
                PSBT_IN_PARTIAL_SIG if key.len() > 1 => {
                    input.partial_sigs.push((key[1..].to_vec(), value))
                }
                PSBT_IN_SIGHASH_TYPE if key.len() == 1 => {
                    if value.len() != 4 {
                        return Err(format!("input {i}: sighash type must be 4 bytes"));
                    }
                    input.sighash_type =
                        Some(u32::from_le_bytes([value[0], value[1], value[2], value[3]]));
                }
                PSBT_IN_REDEEM_SCRIPT if key.len() == 1 => input.redeem_script = Some(value),
                PSBT_IN_FINAL_SCRIPTSIG if key.len() == 1 => input.final_scriptsig = Some(value),
                _ => input.unknown.push((key, value)),
            }
        }
        inputs.push(input);
    }

    let mut outputs = Vec::with_capacity(unsigned_tx.vout.len());
    for i in 0..unsigned_tx.vout.len() {
        let entries = read_map(&mut r)?;
        let mut output = PsbtOutput::default();
        for (key, value) in entries {
            match key[0] {
                PSBT_OUT_REDEEM_SCRIPT if key.len() == 1 => output.redeem_script = Some(value),
                _ => output.unknown.push((key, value)),
            }
        }
        outputs.push(output);
    }

    r.expect_done().map_err(|e| format!("PSBT trailing bytes: {e}"))?;

    Ok(Psbt {
        unsigned_tx,
        inputs,
        outputs,
        unknown_global,
    })
}

pub fn to_bytes(p: &Psbt) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);

    // global map
    write_kv(&mut out, &[PSBT_GLOBAL_UNSIGNED_TX], &p.unsigned_tx.serialize());
    for (key, value) in &p.unknown_global {
        write_kv(&mut out, key, value);
    }
    out.push(0x00);

    for input in &p.inputs {
        if let Some(tx) = &input.non_witness_utxo {
            write_kv(&mut out, &[PSBT_IN_NON_WITNESS_UTXO], tx);
        }
        for (pubkey, sig) in &input.partial_sigs {
            let mut key = vec![PSBT_IN_PARTIAL_SIG];
            key.extend_from_slice(pubkey);
            write_kv(&mut out, &key, sig);
        }
        if let Some(ht) = input.sighash_type {
            write_kv(&mut out, &[PSBT_IN_SIGHASH_TYPE], &ht.to_le_bytes());
        }
        if let Some(redeem) = &input.redeem_script {
            write_kv(&mut out, &[PSBT_IN_REDEEM_SCRIPT], redeem);
        }
        if let Some(final_ss) = &input.final_scriptsig {
            write_kv(&mut out, &[PSBT_IN_FINAL_SCRIPTSIG], final_ss);
        }
        for (key, value) in &input.unknown {
            write_kv(&mut out, key, value);
        }
        out.push(0x00);
    }

    for output in &p.outputs {
        if let Some(redeem) = &output.redeem_script {
            write_kv(&mut out, &[PSBT_OUT_REDEEM_SCRIPT], redeem);
        }
        for (key, value) in &output.unknown {
            write_kv(&mut out, key, value);
        }
        out.push(0x00);
    }

    out
}

pub fn decode_hex(s: &str) -> Result<Psbt, String> {
    let raw = hex_decode(s)?;
    from_bytes(&raw)
}

pub fn encode_hex(p: &Psbt) -> String {
    to_hex(&to_bytes(p))
}

// ---------------------------------------------------------------------------
// creator
// ---------------------------------------------------------------------------

/// Build a PSBT from inputs and outputs (same shapes as createrawtransaction).
/// `time` is stamped as the unsigned transaction's nTime.
pub fn create(
    inputs: &[(String, u32)],
    outputs: &[(String, i64)],
    scripts: &[(String, Vec<u8>)],
    time: u32,
) -> Result<Psbt, String> {
    let unsigned_tx = crate::rawtx::create_raw(inputs, outputs, scripts, time)?;
    let inputs = (0..unsigned_tx.vin.len())
        .map(|_| PsbtInput::default())
        .collect();
    let outputs = (0..unsigned_tx.vout.len())
        .map(|_| PsbtOutput::default())
        .collect();
    Ok(Psbt {
        unsigned_tx,
        inputs,
        outputs,
        unknown_global: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// combiner
// ---------------------------------------------------------------------------

fn merge_opt<T: PartialEq>(a: &mut Option<T>, b: Option<T>, what: &str) -> Result<(), String> {
    match (&a, b) {
        (_, None) => Ok(()),
        (None, Some(v)) => {
            *a = Some(v);
            Ok(())
        }
        (Some(existing), Some(v)) => {
            if *existing == v {
                Ok(())
            } else {
                Err(format!("combinepsbt: conflicting {what}"))
            }
        }
    }
}

fn merge_unknown(
    a: &mut Vec<(Vec<u8>, Vec<u8>)>,
    b: &[(Vec<u8>, Vec<u8>)],
) -> Result<(), String> {
    for (k, v) in b {
        match a.iter().find(|(ek, _)| ek == k) {
            Some((_, ev)) if ev != v => {
                return Err("combinepsbt: conflicting unknown key".into())
            }
            Some(_) => {}
            None => a.push((k.clone(), v.clone())),
        }
    }
    Ok(())
}

/// Combine PSBTs for the same unsigned transaction (BIP174 Combiner role).
pub fn combine(list: &[Psbt]) -> Result<Psbt, String> {
    let first = list.first().ok_or("combinepsbt: no PSBTs given")?;
    let mut out = first.clone();
    for other in &list[1..] {
        if other.unsigned_tx.serialize() != out.unsigned_tx.serialize() {
            return Err("combinepsbt: PSBTs do not share the same unsigned tx".into());
        }
        if other.inputs.len() != out.inputs.len() || other.outputs.len() != out.outputs.len() {
            return Err("combinepsbt: PSBT input/output count mismatch".into());
        }
        merge_unknown(&mut out.unknown_global, &other.unknown_global)?;
        for (i, oi) in other.inputs.iter().enumerate() {
            let tgt = &mut out.inputs[i];
            merge_opt(&mut tgt.non_witness_utxo, oi.non_witness_utxo.clone(), "non_witness_utxo")?;
            merge_opt(&mut tgt.sighash_type, oi.sighash_type, "sighash_type")?;
            merge_opt(&mut tgt.redeem_script, oi.redeem_script.clone(), "redeem_script")?;
            merge_opt(&mut tgt.final_scriptsig, oi.final_scriptsig.clone(), "final_scriptsig")?;
            for (pk, sig) in &oi.partial_sigs {
                match tgt.partial_sigs.iter().find(|(ek, _)| ek == pk) {
                    Some((_, es)) if es != sig => {
                        return Err("combinepsbt: conflicting partial signature".into())
                    }
                    Some(_) => {}
                    None => tgt.partial_sigs.push((pk.clone(), sig.clone())),
                }
            }
            merge_unknown(&mut tgt.unknown, &oi.unknown)?;
        }
        for (i, oo) in other.outputs.iter().enumerate() {
            let tgt = &mut out.outputs[i];
            merge_opt(&mut tgt.redeem_script, oo.redeem_script.clone(), "output redeem_script")?;
            merge_unknown(&mut tgt.unknown, &oo.unknown)?;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// prevout helpers
// ---------------------------------------------------------------------------

fn prev_script_for(
    p: &Psbt,
    i: usize,
    lookup: &dyn Fn(&[u8; 32], u32) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let vin = &p.unsigned_tx.vin[i];
    if let Some(raw) = &p.inputs[i].non_witness_utxo {
        let mut r = crate::legacy::Reader::new(raw);
        if let Ok(tx) = Tx::read(&mut r) {
            if let Some(out) = tx.vout.get(vin.prev_n as usize) {
                return Some(out.script_pubkey.clone());
            }
        }
    }
    lookup(&vin.prev_hash, vin.prev_n)
}

fn partial_sig<'a>(input: &'a PsbtInput, pubkey: &[u8]) -> Option<&'a [u8]> {
    input
        .partial_sigs
        .iter()
        .find(|(pk, _)| pk == pubkey)
        .map(|(_, sig)| sig.as_slice())
}

// ---------------------------------------------------------------------------
// signer
// ---------------------------------------------------------------------------

/// What a signer did per input.
#[derive(Clone, Debug, Default)]
pub struct SignReport {
    pub signed: usize,
    pub complete: bool,
    pub errors: Vec<String>,
}

/// Sign every input the supplied keys (or the wallet key view) can sign, and
/// fill PSBT_IN_PARTIAL_SIG. P2PKH/P2PK inputs get one signature; P2SH
/// multisig inputs (with a redeem script present) get one per owned pubkey.
pub fn sign(
    p: &mut Psbt,
    keys: &[([u8; 32], Vec<u8>)],
    lookup: &dyn Fn(&[u8; 32], u32) -> Option<Vec<u8>>,
) -> Result<SignReport, String> {
    let mut report = SignReport {
        complete: true,
        ..Default::default()
    };

    for i in 0..p.unsigned_tx.vin.len() {
        if p.inputs[i].final_scriptsig.is_some() {
            continue;
        }
        let Some(prev_script) = prev_script_for(p, i, lookup) else {
            report.complete = false;
            report.errors.push(format!("input {i}: prevout script unavailable"));
            continue;
        };
        let Some(spend_type) = spend::solver_type(&prev_script) else {
            report.complete = false;
            report.errors.push(format!("input {i}: non-standard scriptPubKey"));
            continue;
        };
        let hash_type = p.inputs[i].sighash_type.unwrap_or(1) as i32;

        match spend_type {
            spend::SpendType::PubkeyHash(h) => {
                let Some((secret, pubkey)) = keys
                    .iter()
                    .find(|(_, pk)| address::pubkey_payload(pk)[1..] == h[..])
                else {
                    report.complete = false;
                    report.errors.push(format!("input {i}: no key for this P2PKH prevout"));
                    continue;
                };
                let sighash = spend::signature_hash(&p.unsigned_tx, i, &prev_script, hash_type)?;
                let mut sig = spend::sign_msg(secret, &sighash)?;
                sig.push(hash_type as u8);
                set_partial_sig(&mut p.inputs[i], pubkey.clone(), sig);
                report.signed += 1;
            }
            spend::SpendType::PubKey(expected) => {
                let Some((secret, pubkey)) = keys.iter().find(|(_, pk)| *pk == expected) else {
                    report.complete = false;
                    report.errors.push(format!("input {i}: no key for this P2PK prevout"));
                    continue;
                };
                let sighash = spend::signature_hash(&p.unsigned_tx, i, &prev_script, hash_type)?;
                let mut sig = spend::sign_msg(secret, &sighash)?;
                sig.push(hash_type as u8);
                set_partial_sig(&mut p.inputs[i], pubkey.clone(), sig);
                report.signed += 1;
            }
            spend::SpendType::ScriptHash(_) => {
                let Some(redeem) = p.inputs[i].redeem_script.clone() else {
                    report.complete = false;
                    report
                        .errors
                        .push(format!("input {i}: P2SH prevout without a redeem script"));
                    continue;
                };
                if multisig::parse_multisig(&redeem).is_err() {
                    report.complete = false;
                    report
                        .errors
                        .push(format!("input {i}: redeem script is not multisig"));
                    continue;
                }
                let mut added = 0usize;
                // one signature per owned pubkey in the redeem script
                let (_m, pubkeys) = multisig::parse_multisig(&redeem)?;
                for pk in &pubkeys {
                    if let Some((secret, _)) = keys.iter().find(|(_, k)| k == pk) {
                        let sighash =
                            spend::signature_hash(&p.unsigned_tx, i, &redeem, hash_type)?;
                        let mut sig = spend::sign_msg(secret, &sighash)?;
                        sig.push(hash_type as u8);
                        set_partial_sig(&mut p.inputs[i], pk.clone(), sig);
                        added += 1;
                    }
                }
                if added == 0 {
                    report.complete = false;
                    report
                        .errors
                        .push(format!("input {i}: no key for this multisig redeem script"));
                    continue;
                }
                report.signed += added;
            }
        }
    }

    report.complete = report.complete && is_finalizable(p);
    Ok(report)
}

fn set_partial_sig(input: &mut PsbtInput, pubkey: Vec<u8>, sig: Vec<u8>) {
    match input.partial_sigs.iter_mut().find(|(pk, _)| *pk == pubkey) {
        Some((_, existing)) => *existing = sig,
        None => input.partial_sigs.push((pubkey, sig)),
    }
}

/// True when every input has a final scriptSig or enough partial signatures
/// to finalize.
pub fn is_finalizable(p: &Psbt) -> bool {
    (0..p.unsigned_tx.vin.len()).all(|i| can_finalize_input(p, i))
}

fn can_finalize_input(p: &Psbt, i: usize) -> bool {
    let input = &p.inputs[i];
    if input.final_scriptsig.is_some() {
        return true;
    }
    // Without a prevout script we cannot tell the type; a P2SH input that
    // carries its redeem script can still be checked.
    if let Some(redeem) = &input.redeem_script {
        if let Ok((m, pubkeys)) = multisig::parse_multisig(redeem) {
            let have = pubkeys
                .iter()
                .filter(|pk| partial_sig(input, pk).is_some())
                .count();
            return have >= m as usize;
        }
    }
    // P2PKH/P2PK: any single partial signature (the finalizer checks the
    // pubkey hash against the prevout script when it is available).
    !input.partial_sigs.is_empty()
}

// ---------------------------------------------------------------------------
// finalizer
// ---------------------------------------------------------------------------

/// Finalize every input that has enough signatures (BIP174 Finalizer role).
/// Returns true when all inputs are finalized.
pub fn finalize(
    p: &mut Psbt,
    lookup: &dyn Fn(&[u8; 32], u32) -> Option<Vec<u8>>,
) -> Result<bool, String> {
    let mut all_final = true;
    for i in 0..p.unsigned_tx.vin.len() {
        if p.inputs[i].final_scriptsig.is_some() {
            continue;
        }
        let prev_script = prev_script_for(p, i, lookup);
        let finalized = finalize_input(p, i, prev_script.as_deref())?;
        if !finalized {
            all_final = false;
        }
    }
    Ok(all_final)
}

fn finalize_input(p: &mut Psbt, i: usize, prev_script: Option<&[u8]>) -> Result<bool, String> {
    let input = p.inputs[i].clone();

    // P2SH multisig: redeem script present
    if let Some(redeem) = &input.redeem_script {
        if let Ok((m, pubkeys)) = multisig::parse_multisig(redeem) {
            let mut slots: Vec<Option<Vec<u8>>> = Vec::with_capacity(pubkeys.len());
            for pk in &pubkeys {
                slots.push(partial_sig(&input, pk).map(|s| s.to_vec()));
            }
            if slots.iter().flatten().count() >= m as usize {
                let script_sig = multisig::assemble_multisig_scriptsig(&slots, redeem)?;
                let inp = &mut p.inputs[i];
                inp.final_scriptsig = Some(script_sig);
                inp.partial_sigs.clear();
                inp.sighash_type = None;
                return Ok(true);
            }
            return Ok(false);
        }
    }

    // Single-key types need the prevout script to know which form to build.
    let Some(prev_script) = prev_script else {
        return Ok(false);
    };
    match spend::solver_type(prev_script) {
        Some(spend::SpendType::PubkeyHash(h)) => {
            let Some((pubkey, sig)) = input
                .partial_sigs
                .iter()
                .find(|(pk, _)| address::pubkey_payload(pk)[1..] == h[..])
            else {
                return Ok(false);
            };
            let script_sig = spend::script_sig_p2pkh(sig, pubkey);
            let inp = &mut p.inputs[i];
            inp.final_scriptsig = Some(script_sig);
            inp.partial_sigs.clear();
            inp.sighash_type = None;
            Ok(true)
        }
        Some(spend::SpendType::PubKey(expected)) => {
            let Some(sig) = partial_sig(&input, &expected) else {
                return Ok(false);
            };
            let script_sig = spend::script_sig_p2pk(sig);
            let inp = &mut p.inputs[i];
            inp.final_scriptsig = Some(script_sig);
            inp.partial_sigs.clear();
            inp.sighash_type = None;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Verify every finalized input's scriptSig against its prevout script
/// (spend::verify_input — the same check the node runs on relay). Returns
/// Err on the first input that does not verify.
pub fn verify_finalized(
    p: &Psbt,
    lookup: &dyn Fn(&[u8; 32], u32) -> Option<Vec<u8>>,
) -> Result<(), String> {
    let tx = extract_tx(p)?;
    for i in 0..tx.vin.len() {
        let prev_script = prev_script_for(p, i, lookup)
            .ok_or_else(|| format!("input {i}: prevout script unavailable for verification"))?;
        spend::verify_input(&tx, i, &prev_script)
            .map_err(|e| format!("input {i}: finalized scriptSig does not verify: {e}"))?;
    }
    Ok(())
}

/// Assemble the final transaction from a fully finalized PSBT.
pub fn extract_tx(p: &Psbt) -> Result<Tx, String> {
    let mut tx = p.unsigned_tx.clone();
    for (i, vin) in tx.vin.iter_mut().enumerate() {
        let Some(script_sig) = &p.inputs[i].final_scriptsig else {
            return Err(format!("input {i}: not finalized (no final scriptSig)"));
        };
        vin.script_sig = script_sig.clone();
    }
    Ok(tx)
}

// ---------------------------------------------------------------------------
// decoder
// ---------------------------------------------------------------------------

pub fn decode_json(p: &Psbt) -> Value {
    let tx = &p.unsigned_tx;
    let tx_json = json!({
        "txid": internal_to_display(&tx.hash()),
        "version": tx.version,
        "time": tx.time,
        "locktime": tx.locktime,
        "vin": tx.vin.iter().map(|v| json!({
            "txid": internal_to_display(&v.prev_hash),
            "vout": v.prev_n,
            "scriptSig": { "hex": to_hex(&v.script_sig), "asm": crate::rawtx::script_asm(&v.script_sig) },
            "sequence": v.sequence,
        })).collect::<Vec<_>>(),
        "vout": tx.vout.iter().enumerate().map(|(n, o)| json!({
            "n": n,
            "value": o.value as f64 / 1_000_000.0,
            "value_sats": o.value,
            "scriptPubKey": crate::rawtx::decode_script(&o.script_pubkey),
        })).collect::<Vec<_>>(),
    });

    let mut fee = 0i64;
    let mut inputs_json = Vec::new();
    for (i, inp) in p.inputs.iter().enumerate() {
        let mut obj = serde_json::Map::new();
        if let Some(raw) = &inp.non_witness_utxo {
            let mut r = crate::legacy::Reader::new(raw);
            if let Ok(prev) = Tx::read(&mut r) {
                obj.insert("non_witness_utxo".into(), json!({
                    "txid": internal_to_display(&prev.hash()),
                    "time": prev.time,
                    "vout": prev.vout.len(),
                }));
                if let Some(out) = prev.vout.get(p.unsigned_tx.vin[i].prev_n as usize) {
                    fee += out.value;
                }
            } else {
                obj.insert("non_witness_utxo".into(), json!(to_hex(raw)));
            }
        }
        if !inp.partial_sigs.is_empty() {
            let mut sigs = serde_json::Map::new();
            for (pk, sig) in &inp.partial_sigs {
                sigs.insert(to_hex(pk), json!(to_hex(sig)));
            }
            obj.insert("partial_signatures".into(), Value::Object(sigs));
        }
        if let Some(ht) = inp.sighash_type {
            obj.insert("sighash_type".into(), json!(ht));
        }
        if let Some(redeem) = &inp.redeem_script {
            obj.insert("redeem_script".into(), json!({
                "hex": to_hex(redeem),
                "asm": crate::rawtx::script_asm(redeem),
            }));
        }
        if let Some(ss) = &inp.final_scriptsig {
            obj.insert("final_scriptsig".into(), json!({
                "hex": to_hex(ss),
                "asm": crate::rawtx::script_asm(ss),
            }));
        }
        inputs_json.push(Value::Object(obj));
    }
    for out in &p.unsigned_tx.vout {
        fee -= out.value;
    }

    let mut outputs_json = Vec::new();
    for out in &p.outputs {
        let mut obj = serde_json::Map::new();
        if let Some(redeem) = &out.redeem_script {
            obj.insert("redeem_script".into(), json!({
                "hex": to_hex(redeem),
                "asm": crate::rawtx::script_asm(redeem),
            }));
        }
        outputs_json.push(Value::Object(obj));
    }

    json!({
        "tx": tx_json,
        "global_xpubs": [],
        "psbt_version": 0,
        "proprietary": [],
        "inputs": inputs_json,
        "outputs": outputs_json,
        "fee": fee as f64 / 1_000_000.0,
        "fee_sats": fee,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy::{Vin, Vout};

    const HEX_KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn secret() -> [u8; 32] {
        let b = hex_decode(HEX_KEY).unwrap();
        let mut out = [0u8; 32];
        out.copy_from_slice(&b);
        out
    }

    fn pubkey() -> Vec<u8> {
        let secp = secp256k1::Secp256k1::signing_only();
        let sk = secp256k1::SecretKey::from_slice(&secret()).unwrap();
        secp256k1::PublicKey::from_secret_key(&secp, &sk)
            .serialize()
            .to_vec()
    }

    fn p2pkh_for(pubkey: &[u8]) -> Vec<u8> {
        let payload = address::pubkey_payload(pubkey);
        crate::rawtx::p2pkh_script(&payload)
    }

    fn prev_tx_paying(script: Vec<u8>, value: i64) -> Tx {
        Tx {
            version: 1,
            time: 1_700_000_000,
            vin: vec![Vin {
                prev_hash: [0u8; 32],
                prev_n: 0xffff_ffff,
                script_sig: Vec::new(),
                sequence: u32::MAX,
            }],
            vout: vec![Vout {
                value,
                script_pubkey: script,
            }],
            locktime: 0,
        }
    }

    fn prev_txid_display(tx: &Tx) -> String {
        internal_to_display(&tx.hash())
    }

    #[test]
    fn create_roundtrip_keeps_ntime() {
        let dest = address::payload_to_address(&address::pubkey_payload(&pubkey()));
        let p = create(
            &[("ab".repeat(32), 0)],
            &[(dest.clone(), 1_000_000)],
            &[],
            1_797_677_114,
        )
        .unwrap();
        assert_eq!(p.unsigned_tx.time, 1_797_677_114);

        let bytes = to_bytes(&p);
        assert_eq!(&bytes[..5], &MAGIC);
        let back = from_bytes(&bytes).unwrap();
        assert_eq!(to_bytes(&back), to_bytes(&p));
        assert_eq!(back.unsigned_tx.serialize(), p.unsigned_tx.serialize());
        assert_eq!(back.inputs.len(), 1);
        assert_eq!(back.outputs.len(), 1);
    }

    #[test]
    fn sign_finalize_extract_p2pkh() {
        let pk = pubkey();
        let prev = prev_tx_paying(p2pkh_for(&pk), 5_000_000);
        let prev_txid = prev_txid_display(&prev);
        let dest = address::payload_to_address(&address::pubkey_payload(&pk));

        let mut p = create(
            &[(prev_txid, 0)],
            &[(dest, 4_000_000)],
            &[],
            1_797_677_114,
        )
        .unwrap();
        p.inputs[0].non_witness_utxo = Some(prev.serialize());

        let keys = vec![(secret(), pk.clone())];
        let lookup = |_: &[u8; 32], _: u32| None;
        let report = sign(&mut p, &keys, &lookup).unwrap();
        assert_eq!(report.signed, 1);
        assert!(report.complete, "{:?}", report.errors);
        assert_eq!(p.inputs[0].partial_sigs.len(), 1);

        assert!(finalize(&mut p, &lookup).unwrap());
        assert!(p.inputs[0].partial_sigs.is_empty());
        assert!(p.inputs[0].final_scriptsig.is_some());

        let tx = extract_tx(&p).unwrap();
        assert_eq!(tx.time, 1_797_677_114);
        assert_eq!(tx.vin[0].script_sig, p.inputs[0].final_scriptsig.clone().unwrap());
        // the signature must verify against the prevout script
        spend::verify_input(&tx, 0, &p2pkh_for(&pk)).expect("signature verifies");
    }

    #[test]
    fn sign_finalize_p2sh_multisig() {
        let secp = secp256k1::Secp256k1::signing_only();
        let mk = |b: u8| {
            let mut s = [0u8; 32];
            s[31] = b;
            let sk = secp256k1::SecretKey::from_slice(&s).unwrap();
            let pk = secp256k1::PublicKey::from_secret_key(&secp, &sk).serialize().to_vec();
            (s, pk)
        };
        let (s1, pk1) = mk(0x11);
        let (s2, pk2) = mk(0x22);
        let redeem = multisig::redeem_script(2, &[pk1.clone(), pk2.clone()]).unwrap();
        let payload = address::script_hash_payload(&redeem);
        let prev_script = crate::rawtx::p2pkh_script(&payload);
        // p2sh script: OP_HASH160 <20> OP_EQUAL
        let p2sh_script = {
            let mut v = vec![0xa9, 0x14];
            v.extend_from_slice(&payload[1..]);
            v.push(0x87);
            v
        };
        let _ = prev_script;

        let prev = prev_tx_paying(p2sh_script.clone(), 3_000_000);
        let prev_txid = prev_txid_display(&prev);
        let dest = address::payload_to_address(&address::pubkey_payload(&pk1));

        let mut p = create(&[(prev_txid, 0)], &[(dest, 2_000_000)], &[], 1_797_677_114).unwrap();
        p.inputs[0].non_witness_utxo = Some(prev.serialize());
        p.inputs[0].redeem_script = Some(redeem.clone());

        let keys = vec![(s1, pk1.clone()), (s2, pk2.clone())];
        let lookup = |_: &[u8; 32], _: u32| None;
        let report = sign(&mut p, &keys, &lookup).unwrap();
        assert_eq!(report.signed, 2, "{:?}", report.errors);
        assert!(report.complete, "{:?}", report.errors);

        assert!(finalize(&mut p, &lookup).unwrap());
        let tx = extract_tx(&p).unwrap();
        assert_eq!(tx.vin[0].script_sig[0], 0x00, "OP_0 dummy first");
        spend::verify_input(&tx, 0, &p2sh_script).expect("multisig verifies");
    }

    #[test]
    fn combine_merges_partial_sigs() {
        let pk = pubkey();
        let prev = prev_tx_paying(p2pkh_for(&pk), 5_000_000);
        let prev_txid = prev_txid_display(&prev);
        let dest = address::payload_to_address(&address::pubkey_payload(&pk));
        let base = create(&[(prev_txid, 0)], &[(dest, 4_000_000)], &[], 7).unwrap();

        let mut a = base.clone();
        a.inputs[0].non_witness_utxo = Some(prev.serialize());
        let mut b = base.clone();
        b.inputs[0].sighash_type = Some(1);

        let merged = combine(&[a, b]).unwrap();
        assert!(merged.inputs[0].non_witness_utxo.is_some());
        assert_eq!(merged.inputs[0].sighash_type, Some(1));

        // different unsigned tx → refused
        let mut other = base.clone();
        other.unsigned_tx.time = 8;
        assert!(combine(&[base, other]).is_err());
    }

    #[test]
    fn unknown_keys_survive_roundtrip() {
        let dest = address::payload_to_address(&address::pubkey_payload(&pubkey()));
        let mut p = create(&[("ab".repeat(32), 0)], &[(dest, 1)], &[], 5).unwrap();
        p.inputs[0].unknown.push((vec![0x99, 0x01], vec![1, 2, 3]));
        p.unknown_global.push((vec![0x88], vec![9]));
        let back = from_bytes(&to_bytes(&p)).unwrap();
        assert_eq!(to_bytes(&back), to_bytes(&p));
    }
}
