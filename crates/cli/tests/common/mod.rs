//! Running `quire` and making documents to run it on.
// Each test file uses its own part of this.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use quire_pdf::{
    Document, DrawTextOptions, OpenOptions, Rect, SaveOptions, SearchOptions, TextOptions,
};

/// A directory of one test's own.
pub struct Dir(PathBuf);

impl Dir {
    pub fn new(name: &str) -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cli-{}-{n}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    pub fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }

    /// A command that runs in this directory.
    pub fn command<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_quire"));
        c.current_dir(&self.0).args(args);
        c
    }

    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Run {
        Run::from(self.command(args).output().unwrap())
    }

    /// Run and expect exit code 0.
    pub fn ok<S: AsRef<OsStr>>(&self, args: &[S]) -> Run {
        let run = self.run(args);
        assert_eq!(run.code, 0, "{}", run.stderr);
        run
    }

    /// Run and expect exit code 2; returns stderr.
    pub fn fails<S: AsRef<OsStr>>(&self, args: &[S]) -> String {
        let run = self.run(args);
        assert_eq!(run.code, 2, "{}", run.stderr);
        assert!(run.stderr.starts_with("quire: "), "{}", run.stderr);
        run.stderr
    }

    pub fn run_with_stdin(&self, args: &[&str], stdin: &[u8]) -> Run {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        Run::from(child.wait_with_output().unwrap())
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.path(name)).unwrap()
    }

    pub fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        std::fs::write(self.path(name), data).unwrap();
    }

    /// Copy a corpus file here.
    pub fn take(&self, name: &str) -> String {
        let file = Path::new(name).file_name().unwrap().to_str().unwrap();
        std::fs::copy(corpus(name), self.path(file)).unwrap();
        file.to_owned()
    }

    pub fn open(&self, name: &str) -> Document {
        open(self.read(name), None)
    }
}

pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub bytes: Vec<u8>,
    pub stderr: String,
}

impl From<Output> for Run {
    fn from(o: Output) -> Run {
        Run {
            code: o.status.code().expect("killed by a signal"),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            bytes: o.stdout,
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }
}

/// A file of `tests/corpus`; a bare name is one of `generated`.
pub fn corpus(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    if name.contains('/') {
        dir.join(name)
    } else {
        dir.join("generated").join(name)
    }
}

pub fn open(data: Vec<u8>, password: Option<&str>) -> Document {
    let options = OpenOptions {
        password: password.map(str::to_owned),
        ..OpenOptions::default()
    };
    Document::open(data, options).unwrap()
}

pub fn page_count(doc: &Document) -> usize {
    doc.pages().unwrap().len()
}

/// Each page's text, without the blank lines.
pub fn texts(doc: &Document) -> Vec<String> {
    (0..page_count(doc))
        .map(|i| {
            let page = doc.page_text(i, &TextOptions::default()).unwrap();
            let lines: Vec<String> = page.lines().map(|l| l.text()).collect();
            lines.join("\n")
        })
        .collect()
}

pub fn finds(doc: &Document, query: &str) -> bool {
    (0..page_count(doc)).any(|i| {
        let page = doc.page_text(i, &TextOptions::default()).unwrap();
        !page.search(query, &SearchOptions::default()).is_empty()
    })
}

/// A document of 300 x 300 pt pages, each with its text drawn at 20 pt,
/// `leading` sizes from one line to the next.
pub fn make(pages: &[&str], leading: f64) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    let options = DrawTextOptions {
        size: 20.0,
        line_height: leading,
        ..DrawTextOptions::default()
    };
    for (i, text) in pages.iter().enumerate() {
        doc.insert_blank_page(i, Some((300.0, 300.0))).unwrap();
        doc.draw_text(i, text, Rect::new(20.0, 20.0, 290.0, 290.0), &options)
            .unwrap();
    }
    doc
}

pub fn save(doc: &Document) -> Vec<u8> {
    doc.save(&SaveOptions::default()).unwrap()
}
