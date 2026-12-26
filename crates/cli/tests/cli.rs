//! What holds for every command: outputs, streams and exit codes.
#![allow(clippy::unwrap_used)]

mod common;

use std::io::Read;
use std::process::Stdio;

use common::{Dir, make, open, page_count, save};

#[test]
fn an_output_is_never_an_input() {
    let dir = Dir::new("same");
    let file = dir.take("classic.pdf");
    let before = dir.read(&file);
    std::fs::create_dir(dir.path("sub")).unwrap();
    std::fs::hard_link(dir.path(&file), dir.path("link.pdf")).unwrap();
    let full = dir.path(&file).to_str().unwrap().to_owned();

    for output in [
        file.as_str(),
        "./classic.pdf",
        "sub/../classic.pdf",
        &full,
        "link.pdf",
    ] {
        for args in [
            &["rotate", &file, "90", "-o", output][..],
            &["compress", &file, "-o", output],
            &["delete", &file, "1", "-o", output],
            &["extract", &file, "1", "-o", output],
            &["decrypt", &file, "-o", output],
            &["repair", &file, "-o", output],
            &["merge", &file, "-o", output],
            &["text", &file, "-o", output],
            &["info", &file, "-o", output],
        ] {
            let err = dir.fails(args);
            assert!(err.contains("one of the inputs"), "{args:?}: {err}");
        }
    }
    let err = dir.fails(&["merge", "sub/../classic.pdf:1", "-o", "classic.pdf"]);
    assert!(err.contains("one of the inputs"), "{err}");
    assert_eq!(dir.read(&file), before);

    // Another file that exists is overwritten.
    dir.write("old.pdf", "old");
    dir.ok(&["rotate", &file, "90", "-o", "old.pdf"]);
    assert_eq!(page_count(&dir.open("old.pdf")), 3);
}

#[test]
fn stdin_and_stdout() {
    let dir = Dir::new("streams");
    let data = save(&make(&["one", "two"], 1.2));

    let run = dir.run_with_stdin(&["rotate", "-", "90", "-o", "-"], &data);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let doc = open(run.bytes, None);
    assert_eq!(doc.page_info(0).unwrap().rotate, 90);

    let run = dir.run_with_stdin(&["extract", "-", "2", "-o", "x.pdf"], &data);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(page_count(&dir.open("x.pdf")), 1);

    // `--` lets a stdin argument with ranges through.
    let run = dir.run_with_stdin(&["merge", "-o", "-", "--", "-:2", "x.pdf"], &data);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(page_count(&open(run.bytes, None)), 2);

    let run = dir.run_with_stdin(&["merge", "-", "-", "-o", "no.pdf"], &data);
    assert_eq!(run.code, 2);
    assert!(
        run.stderr.contains("stdin can only be read once"),
        "{}",
        run.stderr
    );

    let run = dir.run_with_stdin(&["info", "-"], b"junk");
    assert_eq!(run.code, 2);
    assert!(run.stderr.starts_with("quire: stdin: "), "{}", run.stderr);
}

#[test]
fn a_closed_pipe_ends_quietly() {
    let dir = Dir::new("pipe");
    let line = "many words to fill the pipe ".repeat(100);
    let page = line.replace("pipe ", "pipe\n");
    let pages = vec![page.as_str(); 30];
    dir.write("a.pdf", save(&make(&pages, 1.0)));

    let mut child = dir
        .command(&["text", "a.pdf", "--format", "json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = [0; 1];
    let mut out = child.stdout.take().unwrap();
    out.read_exact(&mut first).unwrap();
    drop(out);
    let done = child.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&done.stderr), "");
}

#[test]
fn help_version_and_usage() {
    let dir = Dir::new("usage");
    let version = dir.ok(&["--version"]).stdout;
    assert_eq!(version, format!("quire {}\n", quire_pdf::version()));
    let help = dir.ok(&["--help"]).stdout;
    assert!(help.contains("Exit codes:"), "{help}");
    assert!(
        dir.ok(&["redact", "--help"])
            .stdout
            .contains("Only page content")
    );

    let unknown = dir.fails(&["nothing"]);
    assert!(unknown.starts_with("quire: unrecognized"), "{unknown}");
    assert_eq!(dir.run::<&str>(&[]).code, 2);
    let missing = dir.fails(&["info", "missing.pdf"]);
    assert!(missing.starts_with("quire: missing.pdf: "), "{missing}");
    assert!(!missing.contains("Os {"), "{missing}");
    let no_output = dir.fails(&["decrypt", "missing.pdf"]);
    assert!(no_output.contains("--output"), "{no_output}");
}
