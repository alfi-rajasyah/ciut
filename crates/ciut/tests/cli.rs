use std::process::Command;

fn ciut() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ciut"))
}

#[test]
fn prints_version() {
    let output = ciut().arg("--version").output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("ciut "));
}

#[test]
fn rejects_unknown_arguments_with_code_2() {
    let output = ciut().arg("--nope").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}
