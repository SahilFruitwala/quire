//! `verify`.

use std::fmt::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use quire_pdf::verify::{ChangeKind, IntegrityStatus, TrustStatus};
use quire_pdf::{SignatureReport, VerifyOptions, signatures_to_json, verify_signatures};

use crate::args::Verify;
use crate::error::{Error, Result, Status};
use crate::io::{self, Session};
use crate::show::printable;

pub fn run(session: &Session, args: &Verify) -> Result<Status> {
    let output = args.report.output.as_deref();
    if let Some(output) = output {
        let mut inputs: Vec<&Path> = vec![&args.input];
        inputs.extend(args.roots.iter().map(|p| p.as_path()));
        session.check_output(output, &inputs)?;
    }
    let data = session.read(&args.input)?;
    let name = io::input_name(&args.input);
    let roots = args
        .roots
        .iter()
        .map(|path| session.read(path))
        .collect::<Result<Vec<_>>>()?;
    let at = match args.at {
        None if !roots.is_empty() => Some(now()?),
        at => at,
    };
    let with_roots = !roots.is_empty();
    let options = VerifyOptions {
        password: session.password(),
        roots,
        at,
        ..VerifyOptions::default()
    };
    let reports = verify_signatures(&data, &options).map_err(|e| session.open_error(&name, &e))?;
    let passed = !reports.is_empty() && reports.iter().all(|r| passes(r, with_roots));
    let report = if args.json {
        format!("{}\n", signatures_to_json(&reports))
    } else {
        as_text(&reports, with_roots, passed)
    };
    io::write_report(output, &report)?;
    Ok(if passed {
        Status::Success
    } else {
        Status::Negative
    })
}

fn now() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .ok_or_else(|| Error::new("the system clock is wrong; give --at"))
}

fn passes(r: &SignatureReport, with_roots: bool) -> bool {
    r.integrity.status == IntegrityStatus::Intact
        && r.later_changes.permitted != Some(false)
        // What was added can't be vouched for, page content included.
        && !matches!(r.later_changes.kind, ChangeKind::Other | ChangeKind::Unknown)
        && (!with_roots || r.trust.status == TrustStatus::Trusted)
}

fn as_text(reports: &[SignatureReport], with_roots: bool, passed: bool) -> String {
    if reports.is_empty() {
        return "No signatures.\n".to_owned();
    }
    // Writing to a `String` can't fail.
    let mut out = String::new();
    for r in reports {
        let _ = writeln!(out, "Signature: {}", printable(&r.field));
        let _ = write!(out, "  Integrity: {}", r.integrity.status.as_str());
        if let Some(problem) = &r.integrity.problem {
            let _ = write!(out, " ({})", printable(problem));
        }
        if r.weak {
            out.push_str(" [weak algorithm or key]");
        }
        out.push('\n');
        let _ = writeln!(out, "  Later changes: {}", changes(r));
        let signer = r.signer.as_ref().map(|s| match &s.common_name {
            Some(name) => printable(name),
            None => printable(&s.subject),
        });
        let _ = writeln!(out, "  Signer: {}", signer.as_deref().unwrap_or("unknown"));
        let _ = write!(out, "  Trust: {}", r.trust.status.as_str());
        if !with_roots {
            out.push_str(" (no --roots)");
        } else if let Some(reason) = &r.trust.reason {
            let _ = write!(out, " ({})", printable(reason));
        }
        out.push('\n');
    }
    let result = if passed { "passed" } else { "NOT passed" };
    let _ = writeln!(out, "Result: {result}");
    out.push_str("Certificate revocation is not checked.\n");
    out
}

fn changes(r: &SignatureReport) -> String {
    let later = &r.later_changes;
    let mut out = match later.kind {
        ChangeKind::None => "none",
        ChangeKind::Signatures => "signatures or validation data",
        ChangeKind::FormFilling => "form filling",
        ChangeKind::Annotations => "annotations",
        ChangeKind::Other => "OTHER CHANGES, which the signature does not cover",
        ChangeKind::Unknown => "UNKNOWN: the file could not be compared",
    }
    .to_owned();
    match later.permitted {
        Some(true) => out.push_str(" (permitted)"),
        Some(false) => out.push_str(" (NOT permitted)"),
        None => {}
    }
    if !later.fields.is_empty() {
        let _ = write!(out, "; fields: {}", printable(&later.fields.join(", ")));
    }
    out
}
