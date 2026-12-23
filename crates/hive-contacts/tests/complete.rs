//! Address suggestions.

mod common;

use common::{
    Device, account_key_other, addr, at, day, device, directory, mail, never, other_key, space, tag,
};
use hive_contacts::{
    CardPatch, Direction, Manual, Observation, observe, suggest, trash, update_contact,
};

const OWN: &str = "ich@example.net";

fn times(d: &mut Device, address: &str, direction: Direction, n: i64, when: i64) {
    for _ in 0..n {
        mail(d, address, None, direction, OWN, "desk", day(when));
    }
}

#[test]
fn ranked_by_frequency_and_recency() {
    let mut d = device(0xaa);
    times(&mut d, "anna.alt@example.org", Direction::Received, 20, 0);
    times(&mut d, "anna.neu@example.org", Direction::Received, 10, 99);
    times(
        &mut d,
        "anna.selten@example.org",
        Direction::Received,
        1,
        99,
    );
    times(&mut d, "anna.gesendet@example.org", Direction::Sent, 1, 99);
    let rows = directory(&d).rows();
    let got: Vec<&str> = suggest(&rows, "anna", day(100), 10)
        .iter()
        .map(|s| s.row.address.as_str())
        .collect();
    // 10·0.977 = 9.77; 20·0.099 = 1.98; 2·0.977 = 1.95 (sent counts double); 1·0.977 = 0.98.
    assert_eq!(
        got,
        [
            "anna.neu@example.org",
            "anna.alt@example.org",
            "anna.gesendet@example.org",
            "anna.selten@example.org"
        ]
    );
}

#[test]
fn matches_name_words_and_local_part() {
    let mut d = device(0xaa);
    let bob = mail(
        &mut d,
        "bob@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let patch = CardPatch {
        name: Some(Manual::Set("Anna-Lena Schmidt".into())),
        ..CardPatch::default()
    };
    update_contact(&mut d, bob, &patch, at(10)).unwrap();
    mail(
        &mut d,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let rows = directory(&d).rows();
    let find = |p: &str| -> Vec<String> {
        let mut v: Vec<String> = suggest(&rows, p, day(2), 10)
            .iter()
            .map(|s| s.row.address.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(find("schm"), ["bob@example.org"]);
    assert_eq!(find("LENA"), ["bob@example.org"]);
    assert_eq!(find("ANNA"), ["anna@example.org", "bob@example.org"]);
    assert_eq!(find("exam").len(), 0, "no match inside the domain");
    assert_eq!(find("  ").len(), 0);
}

#[test]
fn skips_trashed_merged_dupes_and_respects_limit() {
    let mut d = device(0xaa);
    let gone = mail(
        &mut d,
        "anna.weg@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let dir_now0 = directory(&d);
    trash(&mut d, &dir_now0, gone, "bastian", at(5)).unwrap();
    mail(
        &mut d,
        "anna@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let o = Observation {
        address: addr("anna@example.org"),
        name: None,
        direction: Direction::Received,
        account: account_key_other(OWN),
        device: tag("desk"),
        at: day(1),
    };
    observe(&mut d, &space(), &other_key(), &o, &never, day(1)).unwrap();
    mail(
        &mut d,
        "anna.b@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    mail(
        &mut d,
        "anna.c@example.org",
        None,
        Direction::Received,
        OWN,
        "desk",
        day(1),
    );
    let rows = directory(&d).rows();
    let all: Vec<&str> = suggest(&rows, "anna", day(2), 10)
        .iter()
        .map(|s| s.row.address.as_str())
        .collect();
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(!all.contains(&"anna.weg@example.org"));
    assert_eq!(all.iter().filter(|a| **a == "anna@example.org").count(), 1);
    assert_eq!(suggest(&rows, "anna", day(2), 2).len(), 2);
    assert_eq!(suggest(&rows, "anna", day(2), 0).len(), 0);
}
