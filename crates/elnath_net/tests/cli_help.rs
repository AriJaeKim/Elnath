//! Help, version and argument errors of the real binaries. Every child has a
//! deadline and is killed if its test ends early.
use elnath_net::PROTOCOL_ID;
use std::{process::Command, time::Duration};

#[path = "common/child.rs"]
mod child;

const SERVER: &str = env!("CARGO_BIN_EXE_elnath_server");
const CLI: &str = env!("CARGO_BIN_EXE_elnath_cli");
const LIMIT: Duration = Duration::from_secs(30);
/// Stands in for a password in the environment and a token on the command line.
const SECRET: &str = "hunter2-do-not-print";

/// Exit code, stdout and stderr.
fn run(binary: &str, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(binary);
    command.args(args).env(
        "ELNATH_DATABASE_URL",
        format!("postgres://user:{SECRET}@127.0.0.1:1/elnath"),
    );
    let (status, stdout, stderr) = child::output_within(&mut command, LIMIT);
    let status = status.unwrap_or_else(|| panic!("{binary} {args:?} did not exit"));
    for output in [&stdout, &stderr] {
        assert!(!output.contains(SECRET), "{args:?} printed a secret");
        assert!(!output.contains("panicked"), "{args:?}: {output}");
    }
    (status.code().unwrap(), stdout, stderr)
}

#[test]
fn server_help_lists_every_option_and_exits_zero() {
    let (code, help, stderr) = run(SERVER, &["--help"]);
    assert_eq!((code, stderr.as_str()), (0, ""));
    assert!(help.starts_with("Usage: elnath_server "), "{help}");
    for name in [
        "--bind",
        "--seed",
        "--max-players",
        "--save",
        "--pg-schema",
        "--netcode-key-file",
        "--seat-key-file",
        "--previous-seat-key-file",
        "--revocations",
        "--revoke-client",
        "--revoke-token",
        "--revoke-only",
        "--issue",
        "--issue-connect",
        "--client-id",
        "--ttl-secs",
        "--ttl",
        "--addr",
        "--server-addr",
        "--seat",
        "--connect-ttl",
        "--serve-login",
        "--caller-key-file",
        "-h",
        "--help",
        "-V",
        "--version",
        "ELNATH_DATABASE_URL",
    ] {
        // Only the lines that start an entry count, not mentions in prose.
        let listed = help
            .lines()
            .filter(|line| line.starts_with("  ") && !line.starts_with("   "))
            .flat_map(|line| line.split([' ', ',']))
            .any(|word| word == name);
        assert!(listed, "{name} is missing from:\n{help}");
    }
    assert_eq!(run(SERVER, &["-h"]), (0, help, String::new()));
}

#[test]
fn server_version_names_the_package_and_protocol_and_exits_zero() {
    let expected = format!(
        "elnath_net {}\nPROTOCOL_ID 0x{PROTOCOL_ID:016X}\n",
        env!("CARGO_PKG_VERSION")
    );
    for flag in ["--version", "-V"] {
        let (code, stdout, stderr) = run(SERVER, &[flag]);
        assert_eq!((code, stderr.as_str()), (0, ""), "{flag}");
        assert_eq!(stdout.replace("\r\n", "\n"), expected, "{flag}");
    }
}

#[test]
fn server_argument_errors_exit_nonzero_with_usage_and_no_values() {
    let inline = format!("--revoke-token={SECRET}");
    for args in [
        &["--unknown-flag"][..],
        &["--unknown-flag", SECRET],
        &[SECRET],
        &[&inline],
        &["--revoke-token", SECRET],
        &["--revoke-client", SECRET],
        &["--seed", SECRET, "--help"],
    ] {
        let (code, stdout, stderr) = run(SERVER, args);
        assert_eq!((code, stdout.as_str()), (1, ""), "{args:?}");
        assert!(stderr.starts_with("error: "), "{stderr}");
        assert!(stderr.contains("\nUsage: elnath_server "), "{stderr}");
    }
}

/// `std::env::args` panics on such an argument and prints it.
#[test]
fn server_refuses_a_non_unicode_argument_without_printing_it() {
    #[cfg(windows)]
    let argument = {
        use std::os::windows::ffi::OsStringExt;
        let wide: Vec<u16> = SECRET.encode_utf16().chain([0xD800]).collect();
        std::ffi::OsString::from_wide(&wide)
    };
    #[cfg(unix)]
    let argument = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec([SECRET.as_bytes(), &[0xFF]].concat())
    };
    let mut command = Command::new(SERVER);
    command.arg(argument);
    let (status, stdout, stderr) = child::output_within(&mut command, LIMIT);
    assert_eq!(status.expect("server did not exit").code(), Some(1));
    assert_eq!(stdout, "");
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(!stderr.contains(SECRET), "the argument was printed");
}

#[test]
fn cli_help_and_version_exit_zero_and_unknown_flags_do_not() {
    let (code, help, stderr) = run(CLI, &["--help"]);
    assert_eq!((code, stderr.as_str()), (0, ""));
    assert!(help.starts_with("Usage: elnath_cli "), "{help}");
    for flag in ["--inspect-builtin", "--inspect-playtest", "--out"] {
        assert!(help.contains(&format!("\n  {flag} ")), "{flag}");
    }
    assert_eq!(run(CLI, &["-h"]), (0, help, String::new()));
    for flag in ["--version", "-V"] {
        let (code, stdout, stderr) = run(CLI, &[flag]);
        assert_eq!((code, stderr.as_str()), (0, ""), "{flag}");
        assert_eq!(
            stdout.trim_end(),
            format!("elnath_net {}", env!("CARGO_PKG_VERSION"))
        );
    }
    for args in [&["--unknown-flag"][..], &[]] {
        let (code, stdout, stderr) = run(CLI, args);
        assert_eq!((code, stdout.as_str()), (1, ""), "{args:?}");
        assert!(stderr.contains("\nUsage: elnath_cli "), "{stderr}");
    }
}
