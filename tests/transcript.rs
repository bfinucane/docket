//! Golden-transcript harness: every `.dkt` scenario runs through the same shell
//! the REPL uses, against the mock store, and must match its `.out` byte for byte
//! after trailing-whitespace trimming.

use docket::repl::{run_script, Shell};
use docket::session::Session;
use docket::store::MockStore;

fn assert_transcript(script: &str, expected: &str) {
    let mut shell = Shell::new(Session::new(Box::new(MockStore::demo())));
    let actual = run_script(&mut shell, script).expect("script should run");
    assert_eq!(
        actual.trim_end(),
        expected.trim_end(),
        "\n--- actual ---\n{}\n--- expected ---\n{}",
        actual,
        expected
    );
}

#[test]
fn m0_transcript_matches() {
    assert_transcript(
        include_str!("dialect/m0.dkt"),
        include_str!("dialect/m0.out"),
    );
}

#[test]
fn m1b_read_transcript_matches() {
    assert_transcript(
        include_str!("dialect/m1b_read.dkt"),
        include_str!("dialect/m1b_read.out"),
    );
}

#[test]
fn m1b_write_transcript_matches() {
    assert_transcript(
        include_str!("dialect/m1b_write.dkt"),
        include_str!("dialect/m1b_write.out"),
    );
}

#[test]
fn m1b_relation_transcript_matches() {
    assert_transcript(
        include_str!("dialect/m1b_relation.dkt"),
        include_str!("dialect/m1b_relation.out"),
    );
}

#[test]
fn m1b_aggregates_transcript_matches() {
    assert_transcript(
        include_str!("dialect/m1b_aggregates.dkt"),
        include_str!("dialect/m1b_aggregates.out"),
    );
}

#[test]
fn m1b_scripts_transcript_matches() {
    assert_transcript(
        include_str!("dialect/m1b_scripts.dkt"),
        include_str!("dialect/m1b_scripts.out"),
    );
}
