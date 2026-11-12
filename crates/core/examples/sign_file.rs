//! Sign a PDF with openssl doing the private-key step (manual testing).
//! `sign_file in.pdf out.pdf cert.der key.pem [chain.der...]`
//! Set `QUIRE_TSA` to a TSA command, `QUIRE_FIELD` to sign an existing empty field, `QUIRE_RECT` (x1,y1,x2,y2) for a visible one.
use std::io::Write;
use std::process::{Command, Stdio};

use quire_pdf::{Document, OpenOptions, SignOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let [_, input, output, cert, key, chain @ ..] = a.as_slice() else {
        return Err("usage: sign_file in.pdf out.pdf cert.der key.pem [chain.der...]".into());
    };
    let mut doc = Document::open(std::fs::read(input)?, OpenOptions::default())?;
    let rect = std::env::var("QUIRE_RECT").ok().and_then(|r| {
        let v: Vec<f64> = r.split(',').filter_map(|x| x.parse().ok()).collect();
        match v.as_slice() {
            [a, b, c, d] => Some([*a, *b, *c, *d]),
            _ => None,
        }
    });
    let opts = SignOptions {
        certificate: std::fs::read(cert)?,
        chain: chain.iter().map(std::fs::read).collect::<Result<_, _>>()?,
        time: Some("D:20261112120000Z".into()),
        reason: Some("Testing".into()),
        location: Some("Cloud".into()),
        field: std::env::var("QUIRE_FIELD").ok(),
        rect,
        timestamp: std::env::var("QUIRE_TSA").is_ok(),
        ..SignOptions::default()
    };
    let mut prep = doc.prepare_signature(&opts)?;
    let mut child = Command::new("openssl")
        .args(["dgst", "-sha256", "-sign", key])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(prep.signed_attributes())?;
    let sig = child.wait_with_output()?.stdout;
    // QUIRE_TSA: a command reading a TimeStampReq on stdin, writing the response.
    let tsr = match std::env::var("QUIRE_TSA") {
        Ok(cmd) => {
            let req = prep.timestamp_request(&sig)?;
            let mut child = Command::new("sh")
                .args(["-c", &cmd])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            child.stdin.take().ok_or("stdin")?.write_all(&req)?;
            Some(child.wait_with_output()?.stdout)
        }
        Err(_) => None,
    };
    std::fs::write(output, prep.finish(&sig, tsr.as_deref())?)?;
    Ok(())
}
