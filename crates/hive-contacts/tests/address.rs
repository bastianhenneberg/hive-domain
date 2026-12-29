//! Address normalization and keyed ids.

#![expect(clippy::unwrap_used, reason = "tests")]

use hive_contacts::{Address, AddressError, IdKey, account_key, address_id};

fn canon(s: &str) -> String {
    Address::parse(s).unwrap().canonical().to_owned()
}

#[test]
fn normalizes_case_and_whitespace() {
    let a = Address::parse(" Anna@Example.ORG ").unwrap();
    assert_eq!(a.canonical(), "anna@example.org");
    assert_eq!(a.display(), "Anna@Example.ORG");
    assert_eq!(a.local(), "anna");
    assert_eq!(canon("anna@example.org."), "anna@example.org");
}

#[test]
fn unicode_and_punycode_domain_are_one_key() {
    let want = "kontakt@bücher.de";
    assert_eq!(canon("kontakt@bücher.de"), want);
    assert_eq!(canon("Kontakt@BÜCHER.DE"), want);
    assert_eq!(canon("kontakt@xn--bcher-kva.de"), want);
    assert_eq!(canon("kontakt@XN--BCHER-KVA.de"), want);
    assert_eq!(canon("a@xn--mnchen-3ya.de"), "a@münchen.de");
    // RFC 3492, 7.1 (B) Chinese (simplified).
    assert_eq!(
        canon("a@xn--ihqwcrb4cv8a8dqg056pqjye.example"),
        "a@他们为什么不说中文.example"
    );
}

#[test]
fn subaddress_and_dots_stay_distinct() {
    let all = [
        canon("anna+news@example.org"),
        canon("a.nna@example.org"),
        canon("anna@example.org"),
    ];
    assert_eq!(all[0], "anna+news@example.org");
    assert_ne!(all[0], all[2]);
    assert_ne!(all[1], all[2]);
}

#[test]
fn invalid_addresses_rejected() {
    let long_label = format!("a@{}.de", "x".repeat(64));
    let long_all = format!(
        "{}@{}.de",
        "a".repeat(60),
        vec!["y".repeat(60); 4].join(".")
    );
    let cases: &[(&str, AddressError)] = &[
        ("", AddressError::Empty),
        ("   ", AddressError::Empty),
        ("anna.example.org", AddressError::NoAt),
        ("a@b@example.org", AddressError::SeveralAt),
        ("an na@example.org", AddressError::WhiteSpace),
        ("anna@exa\u{0}mple.org", AddressError::ControlCharacters),
        (
            "anna\u{202E}gro@example.org",
            AddressError::ControlCharacters,
        ),
        ("anna\u{200B}@example.org", AddressError::ControlCharacters),
        ("\"a b\"@example.org", AddressError::WhiteSpace),
        ("\"ab\"@example.org", AddressError::Quoted),
        ("anna@[192.0.2.1]", AddressError::DomainLiteral),
        ("@example.org", AddressError::EmptyLocal),
        ("anna@", AddressError::EmptyLabel),
        ("anna@example..org", AddressError::EmptyLabel),
        (long_label.as_str(), AddressError::LabelTooLong),
        ("anna@xn--zz.de", AddressError::BadPunycode),
        ("anna@xn--abc.de", AddressError::BadPunycode),
        (long_all.as_str(), AddressError::TooLong),
    ];
    for (input, want) in cases {
        assert_eq!(Address::parse(input), Err(*want), "{input:?}");
    }
}

#[test]
fn derived_id_is_keyed_stable_and_versioned() {
    let a = Address::parse("anna@example.org").unwrap();
    let same = Address::parse("ANNA@example.org").unwrap();
    let k1 = IdKey([1; 32]);
    let k2 = IdKey([2; 32]);
    assert_eq!(address_id(&k1, &a, 0), address_id(&k1, &same, 0));
    assert_ne!(address_id(&k1, &a, 0), address_id(&k2, &a, 0));
    assert_ne!(address_id(&k1, &a, 0), address_id(&k1, &a, 1));
    assert_eq!(address_id(&k1, &a, 0).uuid().get_version_num(), 8);
    assert!(format!("{k1:?}").ends_with("(..)"), "the key never shows");
    let acc = account_key(&k1, &a);
    assert_eq!(acc.as_str().len(), 16);
    assert!(!acc.as_str().contains("anna"));
    assert_ne!(acc, account_key(&k2, &a));
}

/// Other ids would be other documents: everybody would be there twice.
#[test]
fn derived_ids_are_frozen() {
    let a = Address::parse("anna@example.org").unwrap();
    let key = IdKey([1; 32]);
    let ids = [0, 1].map(|generation| address_id(&key, &a, generation).to_string());
    assert_eq!(
        ids,
        [
            "68c94e32-1388-8e02-9197-96034ed1226b",
            "6f9881e7-24e4-83f0-be52-45daf5e0e02f"
        ]
    );
    assert_eq!(account_key(&key, &a).as_str(), "f55467413a337b67");
}

#[test]
fn length_checked_after_lowercasing() {
    // 'İ' is 2 bytes, its lowercase 'i̇' 3: 30 of them pass as typed (60 bytes) but not lowercased.
    let local = "İ".repeat(30);
    assert_eq!(local.len(), 60);
    assert_eq!(
        Address::parse(&format!("{local}@example.org")),
        Err(AddressError::LocalTooLong)
    );
}
