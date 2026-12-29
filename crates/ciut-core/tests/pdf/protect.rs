use std::path::Path;

use ciut_core::{
    Destination, Error, Outcome,
    pdf::{Password, Protect, Unlock, needs_password},
};
use qpdf::{QPdf, QPdfDictionary, QPdfScalar};

use super::{Builder, Finished, contents, open, run_job};

fn protect(input: &Path, task: Protect) -> Finished {
    run_job(task.job(input.to_owned(), Destination::BesideInput))
}

fn unlock(input: &Path, password: &str) -> Finished {
    let password = Password::new(password);
    run_job(Unlock { password }.job(input.to_owned(), Destination::BesideInput))
}

fn encryption(pdf: &QPdf) -> QPdfDictionary {
    let trailer = pdf.get_trailer().unwrap();
    trailer.get("/Encrypt").unwrap().into()
}

fn number(dictionary: &QPdfDictionary, key: &str) -> i64 {
    QPdfScalar::from(dictionary.get(key).unwrap()).as_i64()
}

fn document() -> Builder {
    let mut builder = Builder::new();
    builder.page("% hello", "");
    builder
}

#[test]
fn adds_and_removes_a_password() {
    let (_folder, input) = document().save();
    assert!(!needs_password(&input).unwrap());

    let task = Protect::new(Password::new("sändi 1"));
    assert!(!format!("{task:?}").contains("ndi"));
    let locked = protect(&input, task).output();
    assert_eq!(locked.file_name().unwrap(), "input-protected.pdf");
    assert!(needs_password(&locked).unwrap());
    let pdf = QPdf::read_encrypted(&locked, "sändi 1").unwrap();
    let encryption = encryption(&pdf);
    assert_eq!(number(&encryption, "/R"), 6);
    assert_eq!(number(&encryption, "/Length"), 256);

    let outcome = unlock(&locked, "wrong").outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::WrongPassword)));
    let unlocked = open(&unlock(&locked, "sändi 1").output());
    assert!(!unlocked.is_encrypted());
    assert_eq!(contents(&unlocked), ["% hello"]);
}

#[test]
fn limits_need_the_owner_password() {
    let (_folder, input) = document().save();
    let permissions = |allow_print, allow_copy| {
        let task = Protect {
            owner_password: Some(Password::new("boss")),
            allow_print,
            allow_copy,
            ..Protect::new(Password::new("user"))
        };
        let output = protect(&input, task).output();
        assert!(QPdf::read_encrypted(&output, "boss").is_ok());
        let pdf = QPdf::read_encrypted(&output, "user").unwrap();
        number(&encryption(&pdf), "/P")
    };
    // Bit 3 allows printing, bit 5 copying.
    let bits = |permissions: i64| (permissions & 0b100 != 0, permissions & 0b1_0000 != 0);
    assert_eq!(bits(permissions(true, true)), (true, true));
    assert_eq!(bits(permissions(false, true)), (false, true));
    assert_eq!(bits(permissions(true, false)), (true, false));
}

#[test]
fn a_file_with_limits_keeps_them_without_a_password() {
    let (_folder, input) = document().save_encrypted("");
    assert!(!needs_password(&input).unwrap());
    for password in ["", "guess"] {
        let outcome = unlock(&input, password).outcome;
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    }
    let outcome = protect(&input, Protect::new(Password::new("mine"))).outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::PasswordRequired)));
    assert!(!open(&unlock(&input, "owner").output()).is_encrypted());
}

#[test]
fn changes_a_password() {
    let (_folder, input) = document().save_encrypted("old");
    let task = Protect {
        current: Some(Password::new("old")),
        ..Protect::new(Password::new("new"))
    };
    let output = protect(&input, task).output();
    assert!(QPdf::read_encrypted(&output, "old").is_err());
    assert!(QPdf::read_encrypted(&output, "owner").is_err());
    assert!(QPdf::read_encrypted(&output, "new").is_ok());
}

#[test]
fn refuses_bad_passwords() {
    let (_folder, input) = document().save();
    let refused = |task| {
        let outcome = protect(&input, task).outcome;
        matches!(outcome, Outcome::Failed(Error::InvalidOptions(_)))
    };
    assert!(refused(Protect::new(Password::new(""))));
    assert!(refused(Protect::new(Password::new("x".repeat(128)))));
    assert!(refused(Protect {
        owner_password: Some(Password::new("same")),
        ..Protect::new(Password::new("same"))
    }));
    let outcome = unlock(&input, "any").outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));
}
