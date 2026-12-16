//! Seed-phrase (BIP39) create/restore flows for the GUI — a headless,
//! display-independent state machine (the app.rs view layer renders it).
//!
//! Scheme provenance: this drives `crate::wallet::{create_wallet_from_seed,
//! restore_wallet_from_seed}` which write the EXACT legacy record set
//! (`hdmnemonic`/`hdpassphrase`/`hdchain` + grade-A `key`/`keymeta`/`name`
//! rows). Matching the file format does not imply matching the derivation path.
//!
//! Honest-capability note (shown in every step): wallets whose keys were
//! created RANDOMLY (all pre-HD wallets) have no seed phrase and CANNOT
//! gain one retroactively — the keys are not derived from any phrase, so no
//! phrase can reproduce them. Seed phrases create NEW wallets or restore
//! existing phrases.
//!
//! Mnemonic hygiene: the phrase lives in [`SecretString`] (zeroized on
//! drop) and is scrubbed the moment the wallet write succeeds or the flow
//! is abandoned.

use crate::seed::SecretString;
use zeroize::Zeroizing;

/// How many keys a created/restored wallet is seeded with (indices
/// 0..count-1 written as legacy key rows; the qt continues from `hdchain`).
pub const DEFAULT_KEY_COUNT: usize = 100;
pub const MAX_KEY_COUNT: usize = 10_000;

pub const HONEST_NOTE: &str = "Random pre-HD keys cannot be added to a seed phrase. \
     Keep a wallet file backup for these keys. For seed-derived addresses, keep the words and \
     any passphrase you used.";

/// New HD wallets use the current path; legacy recovery imports a fixed key range.
pub fn restore_path_note() -> String {
    format!(
        "New HD wallets and seed migration use {}. The restore wizard can recover a range of keys \
         from the older path {} into a separate file. Keep the original backup; an empty \
         balance on one path does not rule out funds on the other.",
        crate::seed::DERIVATION_PATH,
        crate::seed::DERIVATION_PATH_LEGACY,
    )
}

/// UX pass 2 (first run): the brand-new user never had a pre-HD wallet, so the
/// HONEST_NOTE above is noise to them — what they need is what the words DO.
/// Shown when the flow was entered from the welcome menu.
pub const FIRST_RUN_NOTE: &str = "Write the 24 words on paper and keep them somewhere safe. \
     Anyone who has them can spend your coins, and no one — not even tri7 — can recover them \
     for you if the paper is lost.";

#[derive(Debug, Clone, PartialEq)]
pub enum SeedFlowStep {
    /// Choose create vs restore.
    Menu,
    /// 24 words shown ONCE (copy/save), explicit "I saved it" gate.
    CreateReveal,
    /// Confirm by re-entering the words.
    CreateConfirm,
    /// Type/paste a phrase (+ optional passphrase) to restore.
    RestoreInput,
    /// Mnemonic validated; wallet path + key count chosen; write pending.
    Ready,
    /// Written and verified. Carries the derived addresses.
    Done(Vec<String>),
    /// Recovered historical keys; no HD seed or automatic derivation.
    LegacyDone(Vec<String>),
}

/// Public receiving addresses at the same index on the two supported paths.
#[derive(Debug, PartialEq, Eq)]
pub struct RecoveryPreview {
    pub index: u32,
    pub current: String,
    pub legacy: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum RestoreMode {
    #[default]
    Current,
    LegacyKeys,
}

#[derive(Default)]
pub struct RestoreCheck {
    pub index: u32,
    pub reference: String,
    pub preview: Option<RecoveryPreview>,
    pub mode: RestoreMode,
}

impl RecoveryPreview {
    fn derive(mnemonic: &str, passphrase: &str, index: u32) -> Result<Self, String> {
        if index as usize >= MAX_KEY_COUNT {
            return Err(format!("Receiving index must be between 0 and {}.", MAX_KEY_COUNT - 1));
        }
        let address = |coin_type| {
            let secret = Zeroizing::new(crate::seed::derive_triangles_with_coin_type(
                mnemonic, passphrase, 0, 0, index, coin_type,
            )?);
            crate::keytool::secret_to_address(&secret, true)
        };
        Ok(Self {
            index,
            current: address(crate::seed::TRI_COIN_TYPE)?,
            legacy: address(crate::seed::TRI_COIN_TYPE_LEGACY)?,
        })
    }

    /// An address match establishes derivation at this index only.
    /// It cannot establish the wallet's balance or recover imported keys.
    pub fn match_note(&self, reference: &str) -> &'static str {
        let reference = reference.trim();
        if reference.is_empty() {
            "Compare these addresses with a saved receiving address at the same index."
        } else if reference == self.current && reference == self.legacy {
            "The address is ambiguous. Keep your backup and check another index."
        } else if reference == self.current {
            "Matches the current TRI path (2223)."
        } else if reference == self.legacy {
            "Matches the older path (2222). Select legacy key recovery and a new file."
        } else {
            "Neither address matches. Check the index, words and passphrase; keep your backup."
        }
    }

    fn validate_reference(&self, reference: &str, count: usize) -> Result<(), String> {
        let reference = reference.trim();
        if reference.is_empty() {
            return Ok(());
        }
        if reference != self.current || reference == self.legacy {
            return Err(self.match_note(reference).into());
        }
        if self.index as usize >= count {
            return Err("Increase the address count to include the matching receiving index.".into());
        }
        Ok(())
    }
}

pub struct SeedFlow {
    pub step: SeedFlowStep,
    /// The generated phrase (create flow) — zeroized on drop.
    pub mnemonic: Option<SecretString>,
    /// BIP39 passphrase ("25th word"); empty = none.
    pub passphrase: String,
    /// Text buffer for confirm/restore input.
    pub words_input: String,
    /// CreateReveal gate: the user asserted the words were saved.
    pub saved_confirmed: bool,
    /// Target wallet file.
    pub wallet_path: String,
    /// How many keys to derive and write.
    pub key_count: usize,
    /// Present only after validating a restored phrase. Never stores keys.
    pub restore_check: Option<RestoreCheck>,
    pub error: Option<String>,
    /// UX audit (H2): true when create was auto-begun on first open — the
    /// reveal screen then tells a restoring user how to get to Restore.
    pub auto_began: bool,
    /// UX pass 2: entered from the first-run welcome menu. The seed screen then
    /// speaks to someone who has never held a wallet (FIRST_RUN_NOTE) instead
    /// of explaining pre-HD key internals they will never meet.
    pub first_run: bool,
}

impl SeedFlow {
    pub fn new(default_wallet_path: String) -> Self {
        SeedFlow {
            step: SeedFlowStep::Menu,
            mnemonic: None,
            passphrase: String::new(),
            words_input: String::new(),
            saved_confirmed: false,
            wallet_path: default_wallet_path,
            key_count: DEFAULT_KEY_COUNT,
            restore_check: None,
            error: None,
            auto_began: false,
            first_run: false,
        }
    }

    /// BEGIN CREATE: generate a fresh 24-word phrase (OS CSPRNG) and move to
    /// the one-time reveal. Failures (CSPRNG) surface as step errors.
    pub fn begin_create(&mut self) {
        match crate::seed::generate_mnemonic_24() {
            Ok(m) => {
                self.restore_check = None;
                self.mnemonic = Some(SecretString(m));
                self.words_input.clear();
                self.saved_confirmed = false;
                self.error = None;
                self.step = SeedFlowStep::CreateReveal;
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// BEGIN RESTORE: paste-a-phrase step.
    pub fn begin_restore(&mut self) {
        self.restore_check = None;
        self.mnemonic = None;
        self.words_input.clear();
        self.passphrase.clear();
        self.error = None;
        self.step = SeedFlowStep::RestoreInput;
    }

    /// CreateReveal → CreateConfirm (gated on the "I saved it" checkbox).
    pub fn confirm_saved(&mut self) {
        if !self.saved_confirmed {
            self.error = Some(
                "Tick the box to confirm you wrote the words down — this is the only copy.".into(),
            );
            return;
        }
        self.error = None;
        self.step = SeedFlowStep::CreateConfirm;
    }

    /// CreateConfirm: re-entered words must match the generated phrase
    /// exactly (whitespace-insensitive, like the restore path). Only a full
    /// match advances to Ready.
    pub fn submit_create_confirm(&mut self) {
        let Some(m) = self.mnemonic.as_ref() else {
            self.error = Some("no generated phrase in flight".into());
            return;
        };
        let want = crate::seed::split_words(m);
        let got = crate::seed::split_words(&self.words_input);
        if want != got {
            self.error = Some(format!(
                "The words do not match ({} of {} entered). That means the copy on paper is \
                 wrong somewhere — check it against the words above before continuing.",
                got.len(),
                want.len()
            ));
            return;
        }
        self.error = None;
        self.step = SeedFlowStep::Ready;
    }

    /// RestoreInput: validate the typed phrase (checksum + wordlist) and
    /// move to Ready. Whitespace-runs in the input are canonicalized (the
    /// BIP39-standard restore; see seed.rs for the legacy raw-string note).
    pub fn submit_restore(&mut self) {
        match crate::seed::normalize_words(&self.words_input) {
            Some(canonical) if crate::seed::check_mnemonic(&canonical) => {
                let canonical = SecretString(canonical);
                match RecoveryPreview::derive(&canonical, &self.passphrase, 0) {
                    Ok(preview) => {
                        self.mnemonic = Some(canonical);
                        self.restore_check = Some(RestoreCheck {
                            preview: Some(preview),
                            ..RestoreCheck::default()
                        });
                        self.error = None;
                        self.step = SeedFlowStep::Ready;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            _ => {
                self.error = Some(
                    "That phrase did not check out: a word is misspelled, or the words are in \
                     the wrong order. Type the 12 or 24 words again, exactly as they were \
                     written down."
                        .into(),
                );
            }
        }
    }

    /// Recalculate the address pair for a selected receiving index, offline.
    pub fn refresh_restore_preview(&mut self) -> Result<(), String> {
        if self.step != SeedFlowStep::Ready {
            return Err("Restore is not ready.".into());
        }
        let mnemonic = self.mnemonic.as_ref().ok_or("No validated phrase.")?;
        let check = self.restore_check.as_mut().ok_or("No restore in progress.")?;
        check.preview = None;
        check.preview = Some(RecoveryPreview::derive(mnemonic, &self.passphrase, check.index)?);
        Ok(())
    }

    /// READY → DONE: write the wallet (exact legacy records) and scrub the
    /// in-memory phrase. Returns the derived addresses for the summary.
    pub fn execute(&mut self) -> Result<Vec<String>, String> {
        if self.step != SeedFlowStep::Ready {
            return Err("flow is not in the ready state".into());
        }
        if self.wallet_path.trim().is_empty() {
            return Err("choose a wallet file path first".into());
        }
        if self.key_count == 0 || self.key_count > MAX_KEY_COUNT {
            return Err(format!(
                "key count out of range 1..={}: {}",
                MAX_KEY_COUNT, self.key_count
            ));
        }
        let phrase = self.mnemonic.as_ref().ok_or("No validated phrase.")?;
        let path = std::path::PathBuf::from(self.wallet_path.trim());
        let legacy = self.restore_check.as_ref()
            .filter(|check| check.mode == RestoreMode::LegacyKeys);
        let restored_legacy = legacy.is_some();
        let addresses = if let Some(check) = legacy {
            // The core recovery function rechecks the legacy-only match and
            // destination before writing, even with a stale UI preview.
            crate::wallet::recover_legacy_wallet_from_seed(
                &path, phrase, &self.passphrase, self.key_count,
                &check.reference, check.index,
            )?
        } else {
            // Recompute on write, even if the UI has an old preview.
            if let Some(check) = &self.restore_check {
                if !check.reference.trim().is_empty() {
                    let preview = RecoveryPreview::derive(phrase, &self.passphrase, check.index)?;
                    preview.validate_reference(&check.reference, self.key_count)?;
                }
            }
            let out = crate::wallet::restore_wallet_from_seed(
                &path, phrase, &self.passphrase, self.key_count,
            )?;
            out.keys.iter().map(|k| k.address.clone()).collect()
        };
        // Clear the flow's phrase. Legacy key recovery does not persist the
        // phrase or passphrase at all; the current HD wallet retains them.
        self.mnemonic = None;
        self.words_input.clear();
        self.passphrase.clear();
        self.restore_check = None;
        self.step = if restored_legacy {
            SeedFlowStep::LegacyDone(addresses.clone())
        } else {
            SeedFlowStep::Done(addresses.clone())
        };
        Ok(addresses)
    }

    /// Abandon the flow entirely (scrubs the phrase).
    pub fn abandon(&mut self) {
        self.restore_check = None;
        self.mnemonic = None;
        self.words_input.clear();
        self.passphrase.clear();
        self.error = None;
        self.step = SeedFlowStep::Menu;
    }

    /// The reveal text (create flow only; consumed by the view layer).
    pub fn revealed_words(&self) -> Option<String> {
        self.mnemonic.as_deref().map(|s| s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow() -> SeedFlow {
        SeedFlow::new("/tmp/tri7_seed_flow_test/wallet.dat".into())
    }

    const MN12: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const MN24: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";

    #[test]
    fn create_flow_full_state_machine() {
        let dir = crate::testsupport::test_dir("tri7seedflow_create");
        let mut f = SeedFlow::new(dir.join("wallet.dat").display().to_string());
        assert_eq!(f.step, SeedFlowStep::Menu);

        f.begin_create();
        assert_eq!(f.step, SeedFlowStep::CreateReveal);
        let words = f.revealed_words().unwrap();
        assert_eq!(crate::seed::split_words(&words).len(), 24);
        assert!(crate::seed::check_mnemonic(&words));

        // the reveal gate refuses until the box is ticked
        f.confirm_saved();
        assert_eq!(f.step, SeedFlowStep::CreateReveal);
        assert!(f.error.is_some());
        f.saved_confirmed = true;
        f.confirm_saved();
        assert_eq!(f.step, SeedFlowStep::CreateConfirm);

        // a wrong confirmation stays on CreateConfirm
        f.words_input = "abandon ".repeat(24);
        f.submit_create_confirm();
        assert_eq!(f.step, SeedFlowStep::CreateConfirm);
        assert!(f.error.as_deref().unwrap().contains("do not match"));

        // the exact words advance to Ready and execute writes the wallet
        f.words_input = words.clone();
        f.submit_create_confirm();
        assert_eq!(f.step, SeedFlowStep::Ready);
        let addresses = f.execute().unwrap();
        assert_eq!(addresses.len(), DEFAULT_KEY_COUNT);
        assert_eq!(f.step, SeedFlowStep::Done(addresses.clone()));
        // phrase scrubbed after the write
        assert!(f.mnemonic.is_none());
        assert!(f.revealed_words().is_none());
        // every address re-derives from the phrase (which wallet.dat holds)
        let w = crate::wallet::read_wallet(std::path::Path::new(
            &dir.join("wallet.dat").display().to_string(),
        ))
        .unwrap();
        assert_eq!(w.keys.len(), DEFAULT_KEY_COUNT);
        assert_eq!(
            w.keys.iter().map(|k| k.address.clone()).collect::<Vec<_>>(),
            addresses
        );
        assert!(w.hd_mnemonic.is_some());
        assert_eq!(w.hd_chain_index, Some(DEFAULT_KEY_COUNT as i64));
    }

    #[test]
    fn restore_flow_whitespace_insensitive_with_passphrase() {
        let dir = crate::testsupport::test_dir("tri7seedflow_restore");
        let mut f = SeedFlow::new(dir.join("wallet.dat").display().to_string());
        f.begin_restore();
        assert_eq!(f.step, SeedFlowStep::RestoreInput);

        // junk is refused and stays on RestoreInput
        f.words_input = "not a real phrase at all".into();
        f.submit_restore();
        assert_eq!(f.step, SeedFlowStep::RestoreInput);
        assert!(f.error.as_deref().unwrap().contains("did not check out"));

        // a checksum-corrupted phrase is refused
        f.words_input = MN12.replace("about", "actor");
        f.submit_restore();
        assert_eq!(f.step, SeedFlowStep::RestoreInput);

        // newline/tab-mangled paste of a valid phrase advances; the
        // canonical form derives the canonical keys
        f.words_input = format!("\t{}\n", MN12);
        f.passphrase = "25th word".into();
        f.submit_restore();
        assert_eq!(f.step, SeedFlowStep::Ready);
        f.key_count = 3;
        let addresses = f.execute().unwrap();
        assert_eq!(addresses.len(), 3);
        for (i, a) in addresses.iter().enumerate() {
            let sec = crate::seed::derive_triangles(MN12, "25th word", 0, 0, i as u32).unwrap();
            let secp = secp256k1::Secp256k1::signing_only();
            let sk = secp256k1::SecretKey::from_slice(&sec).unwrap();
            let pk = secp256k1::PublicKey::from_secret_key(&secp, &sk);
            assert_eq!(crate::wallet::pubkey_to_address(&pk.serialize()), *a);
        }
    }

    // Public BIP39 fixture addresses pinned to the independent C++ reference
    // in wallet::seed_tests. No chain, RPC or user wallet involved.
    #[test]
    fn preview_matches_both_paths_and_passphrase() {
        let mut f = flow();
        f.begin_restore();
        f.words_input = MN12.into();
        f.submit_restore();
        assert_eq!(f.step, SeedFlowStep::Ready);
        let check = f.restore_check.as_ref().unwrap();
        let preview = check.preview.as_ref().unwrap();
        assert_eq!(preview.current, "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6");
        assert_eq!(preview.legacy, "TDrHzzu8pwHh1i4p2UwCFcQi3ktsBXpDDy");
        f.restore_check.as_mut().unwrap().index = 2;
        f.passphrase = "25th word".into();
        f.refresh_restore_preview().unwrap();
        let preview = f.restore_check.as_ref().unwrap().preview.as_ref().unwrap();
        assert_eq!(preview.index, 2);
        assert_eq!(preview.current, "TVV38ypCEuAZVcvbE3WFMgKcqdUxAzSnVr");
        assert_eq!(preview.legacy, "TSp4ApzLKoZ3SdHCHT6nTL6WP4Nhxdnpds");
        f.abandon();
        assert!(f.restore_check.is_none());
    }

    #[test]
    fn supplied_address_gates_write_and_requires_included_index() {
        let dir = crate::testsupport::test_dir("tri7seedflow_address_guard");
        let path = dir.join("wallet.dat");
        let mut f = SeedFlow::new(path.display().to_string());
        f.begin_restore();
        f.words_input = MN12.into();
        f.submit_restore();
        f.key_count = 1;
        let check = f.restore_check.as_mut().unwrap();
        // Use index 1 while the displayed preview is still index 0.
        check.index = 1;
        check.reference = "TTnL9domAvoj5jbEdFdWegx3J9GpguXeKs".into();
        assert!(f.execute().unwrap_err().contains("older path"));
        assert!(!path.exists());
        f.restore_check.as_mut().unwrap().reference = "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6".into();
        assert!(f.execute().unwrap_err().contains("Neither address matches"));
        assert!(!path.exists());
        f.restore_check.as_mut().unwrap().reference = "TBJZfB8YUHdo1iXSa1TRtoycL8rHAmiUPk".into();
        f.passphrase = "wrong passphrase".into();
        assert!(f.execute().unwrap_err().contains("Neither address matches"));
        assert!(!path.exists());
        f.passphrase.clear();
        assert!(f.execute().unwrap_err().contains("Increase the address count"));
        assert!(!path.exists());
        f.restore_check.as_mut().unwrap().index = MAX_KEY_COUNT as u32;
        assert!(f.execute().unwrap_err().contains("Receiving index"));
        assert!(!path.exists());
        f.restore_check.as_mut().unwrap().index = 1;
        f.key_count = 2;
        let addresses = f.execute().unwrap();
        assert_eq!(addresses[1], "TBJZfB8YUHdo1iXSa1TRtoycL8rHAmiUPk");
        let reopened = crate::wallet::read_wallet(&path).unwrap();
        assert!(reopened.keys.iter().any(|k| k.address == addresses[1]));
        assert!(f.restore_check.is_none());

        // Contradictory recovery information cannot change an existing file.
        let original = std::fs::read(&path).unwrap();
        f.begin_restore();
        f.words_input = MN12.into();
        f.submit_restore();
        f.restore_check.as_mut().unwrap().reference = "TDrHzzu8pwHh1i4p2UwCFcQi3ktsBXpDDy".into();
        assert!(f.execute().unwrap_err().contains("older path"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    #[test]
    fn legacy_recovery_reopens_exact_historical_keys_without_hd_seed() {
        let dir = crate::testsupport::test_dir("legacy_restore_flow");
        let path = dir.join("legacy.dat");
        let mut f = SeedFlow::new(path.display().to_string());
        f.begin_restore();
        f.words_input = MN12.into();
        f.passphrase = "25th word".into();
        f.submit_restore();
        f.key_count = 3;
        let check = f.restore_check.as_mut().unwrap();
        check.mode = RestoreMode::LegacyKeys;
        check.index = 2;
        assert!(f.execute().unwrap_err().contains("saved public address"));
        assert!(!path.exists());
        f.restore_check.as_mut().unwrap().reference = "TVV38ypCEuAZVcvbE3WFMgKcqdUxAzSnVr".into();
        assert!(f.execute().unwrap_err().contains("legacy 2222"));
        assert!(!path.exists());
        f.restore_check.as_mut().unwrap().reference = "TSp4ApzLKoZ3SdHCHT6nTL6WP4Nhxdnpds".into();
        f.passphrase = "incorrect".into();
        assert!(f.execute().unwrap_err().contains("legacy 2222"));
        assert!(!path.exists());
        f.passphrase = "25th word".into();
        f.key_count = 2;
        assert!(f.execute().unwrap_err().contains("including the saved address index"));
        assert!(!path.exists());
        f.key_count = 3;
        let addresses = f.execute().unwrap();
        assert_eq!(f.step, SeedFlowStep::LegacyDone(addresses.clone()));
        assert_eq!(addresses[2], "TSp4ApzLKoZ3SdHCHT6nTL6WP4Nhxdnpds");
        assert!(f.mnemonic.is_none());
        assert!(f.passphrase.is_empty());
        assert!(f.restore_check.is_none());
        let w = crate::wallet::read_wallet(&path).unwrap();
        assert_eq!(w.keys.len(), 3);
        assert!(w.hd_mnemonic.is_none() && w.hd_chain_index.is_none() && w.hd_passphrase.is_none());
        for key in &w.keys {
            assert_eq!(key.created, Some(1));
            assert!(addresses.contains(&key.address));
        }
        let mut wallet = crate::wallet::WalletHandle::open_readwrite(&path).unwrap();
        assert!(wallet.generate_hd_key("").is_err());
        drop(wallet);
        // Neither a retry nor an unrelated file may be overwritten.
        let before = std::fs::read(&path).unwrap();
        assert!(crate::wallet::recover_legacy_wallet_from_seed(
            &path, MN12, "25th word", 3, &addresses[2], 2,
        ).unwrap_err().contains("new wallet file"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn restore_refuses_to_overwrite_a_seeded_wallet() {
        let dir = crate::testsupport::test_dir("tri7seedflow_dup");
        let path = dir.join("wallet.dat");
        crate::wallet::restore_wallet_from_seed(&path, MN12, "", 1).unwrap();

        let mut f = SeedFlow::new(path.display().to_string());
        f.begin_restore();
        f.words_input = MN24.into();
        f.submit_restore();
        assert_eq!(f.step, SeedFlowStep::Ready);
        f.key_count = 1;
        let err = f.execute().unwrap_err();
        assert!(err.contains("already has an HD seed"), "{}", err);
        // flow stays ready (caller can fix the path); the file is untouched
        assert_eq!(f.step, SeedFlowStep::Ready);
        let w = crate::wallet::read_wallet(&path).unwrap();
        assert_eq!(w.hd_mnemonic.as_deref(), Some(MN12));
    }

    #[test]
    fn abandon_scrubs_everything() {
        let mut f = flow();
        f.begin_create();
        assert!(f.revealed_words().is_some());
        f.words_input = "leftover".into();
        f.passphrase = "sekrit".into();
        f.abandon();
        assert_eq!(f.step, SeedFlowStep::Menu);
        assert!(f.mnemonic.is_none());
        assert!(f.words_input.is_empty());
        assert!(f.passphrase.is_empty());
    }

    #[test]
    fn execute_rejects_bad_targets_and_counts() {
        let mut f = flow();
        f.begin_restore();
        f.words_input = MN12.into();
        f.submit_restore();
        // empty path
        f.wallet_path = "  ".into();
        assert!(f.execute().unwrap_err().contains("wallet file path"));
        f.wallet_path = "/proc/definitely/impossible/wallet.dat".into();
        assert!(f.execute().is_err());
        f.wallet_path = "/tmp/tri7seedflow_badcount/wallet.dat".into();
        f.key_count = 0;
        assert!(f.execute().unwrap_err().contains("out of range"));
        f.key_count = MAX_KEY_COUNT + 1;
        assert!(f.execute().unwrap_err().contains("out of range"));
    }
}
