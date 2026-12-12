use std::fs;
use std::process::Command;

fn check_scratch(binary: &str, size: [&str; 2]) {
    let parent = tempfile::tempdir().unwrap();
    let scratch = parent.path().join("shared scratch");
    let existing = scratch.join("round-0");
    fs::create_dir_all(&existing).unwrap();
    let marker = existing.join("keep.txt");
    fs::write(&marker, "unrelated").unwrap();

    let output = Command::new(binary)
        .args(size)
        .args(["--rounds", "1", "--scratch"])
        .arg(&scratch)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(marker).unwrap(), "unrelated");
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 1);
    assert_eq!(fs::read_dir(existing).unwrap().count(), 1);
}

#[test]
fn journal_benchmark_preserves_existing_files() {
    check_scratch(env!("CARGO_BIN_EXE_nfr-agent-io"), ["--burst", "32"]);
}

#[test]
fn residual_benchmark_preserves_existing_files() {
    check_scratch(env!("CARGO_BIN_EXE_nfr-residual"), ["--cycles", "2"]);
}

#[test]
fn context_benchmark_preserves_existing_files() {
    check_scratch(env!("CARGO_BIN_EXE_nfr-context"), ["--files", "100"]);
}
