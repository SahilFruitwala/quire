//! `fields` and `fill`.

use std::fmt::Write;

use quire_pdf::{FieldInfo, FieldKind, FieldValue, SaveOptions};
use serde_json::{Value, json};

use crate::args::{Fields, Fill};
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Session};
use crate::show::printable;

pub fn fields(session: &Session, args: &Fields) -> Result<Status> {
    let output = args.report.output.as_deref();
    if let Some(output) = output {
        session.check_output(output, &[&args.input])?;
    }
    let input = session.open(&args.input)?;
    let fields = input.doc.fields().context(&input.name)?;
    session.warnings(&input.name, &input.doc);
    let report = if args.json {
        as_json(&fields)
    } else {
        as_text(&fields)
    };
    if fields.is_empty() {
        session.note(format_args!("{}: no form fields", input.name));
    }
    io::write_report(output, &report)?;
    Ok(Status::Success)
}

/// One line per field: name, type, value and options, tab separated.
fn as_text(fields: &[FieldInfo]) -> String {
    let mut out = String::new();
    for f in fields {
        // Writing to a `String` can't fail.
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}",
            printable(&f.name),
            f.kind.as_str(),
            printable(&f.value.join(", ")),
            printable(&f.options.join(", ")),
        );
    }
    out
}

fn as_json(fields: &[FieldInfo]) -> String {
    let fields: Vec<Value> = fields
        .iter()
        .map(|f| {
            json!({
                "name": f.name,
                "type": f.kind.as_str(),
                "value": f.value,
                "options": f.options,
                "readOnly": f.read_only,
                "required": f.required,
            })
        })
        .collect();
    format!("{}\n", Value::from(fields))
}

pub fn fill(session: &Session, args: &Fill) -> Result<Status> {
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let mut input = session.open(&args.input)?;
    let fields = input.doc.fields().context(&input.name)?;

    // Values by field, in the order first set.
    let mut set: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, value) in &args.set {
        match set.iter_mut().find(|(n, _)| n == name) {
            Some((_, values)) => values.push(value),
            None => set.push((name, vec![value])),
        }
    }
    for (name, values) in set {
        let Some(field) = fields.iter().find(|f| f.name == name) else {
            let name = printable(name);
            return Err(Error::about(
                &input.name,
                format_args!("no field named '{name}'"),
            ));
        };
        let value = field_value(field.kind, &values)
            .map_err(|why| Error::about(&input.name, format_args!("field '{name}': {why}")))?;
        input.doc.set_field(name, value).context(&input.name)?;
    }
    if args.flatten {
        input.doc.flatten(None).context(&input.name)?;
    }
    session.save(&input, &SaveOptions::default(), output)?;
    Ok(Status::Success)
}

fn field_value(kind: FieldKind, values: &[&str]) -> std::result::Result<FieldValue, &'static str> {
    if kind == FieldKind::ListBox {
        let values = values.iter().map(|v| (*v).to_owned()).collect();
        return Ok(FieldValue::Choice(values));
    }
    let [value] = values else {
        return Err("set more than once, and it is not a list box");
    };
    if kind != FieldKind::Checkbox {
        return Ok(FieldValue::Text((*value).to_owned()));
    }
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Ok(FieldValue::Checked(true)),
        "false" | "no" | "off" => Ok(FieldValue::Checked(false)),
        _ => Err("a check box takes true, false, yes, no, on or off"),
    }
}
