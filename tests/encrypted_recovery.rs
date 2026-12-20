//! Public BIP39 recovery fixtures only; no network, real wallets or funds.
use std::{collections::BTreeSet, fs};

use tri7_core::{wallet, wallet_encrypt};

#[test]
fn recovered_wallet_addresses_remain_watchable_and_unlockable_after_reopen() {
    let words = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    let phrase = "25th word";
    let password = "disposable fixture wallet password";
    for (legacy, reference) in [
        (false, "TVV38ypCEuAZVcvbE3WFMgKcqdUxAzSnVr"),
        (true, "TSp4ApzLKoZ3SdHCHT6nTL6WP4Nhxdnpds"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallet.dat");
        if legacy {
            wallet::recover_legacy_wallet_from_seed(&path, words, phrase, 3, reference, 2)
                .unwrap();
        } else {
            wallet::restore_wallet_from_seed(&path, words, phrase, 3).unwrap();
        }

        // The independent, published reference must be among the saved keys.
        let original = wallet::read_wallet(&path).unwrap();
        assert_eq!(original.keys.len(), 3);
        let expected: BTreeSet<String> =
            original.keys.iter().map(|key| key.address.clone()).collect();
        assert_eq!(expected.len(), 3);
        assert!(expected.contains(reference));
        drop(original);

        let report = wallet_encrypt::encrypt_wallet(&path, password).unwrap();
        assert_eq!(report.keys, 3);
        assert_eq!(report.mnemonic, !legacy);
        assert!(wallet_encrypt::is_encrypted(&path));

        // All readers open the saved SQLite wallet anew. A locked reader can
        // still identify the addresses; it must not return signing keys.
        let encrypted = fs::read(&path).unwrap();
        assert!(wallet::read_wallet(&path).is_err());
        let locked = wallet::read_wallet_allow_encrypted(&path).unwrap();
        assert!(locked.encrypted);
        assert!(locked.keys.is_empty());
        assert!(locked.hd_mnemonic.is_none());
        drop(locked);

        for _ in 0..2 {
            let watched: BTreeSet<String> = wallet_encrypt::read_pubkeys(&path)
                .unwrap()
                .iter()
                .map(|key| wallet::pubkey_to_address(key))
                .collect();
            assert_eq!(watched, expected);
            // BIP39 recovery passphrase is not the wallet unlock password.
            assert!(wallet_encrypt::decrypt_wallet(&path, phrase).is_err());
            let unlocked = wallet_encrypt::decrypt_wallet(&path, password).unwrap();
            assert_eq!(unlocked.len(), 3);
            let addresses: BTreeSet<String> = unlocked
                .iter()
                .map(|(key, _)| wallet::pubkey_to_address(key))
                .collect();
            assert_eq!(addresses, expected);
            drop(unlocked);
            assert!(fs::read(&path).unwrap() == encrypted);
        }
    }
}
