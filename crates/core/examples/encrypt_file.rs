//! `encrypt_file <in.pdf> <out.pdf> <aes256|aes128> <stream|classic> [password]`:
//! save the input encrypted (D118) with user password `user` and owner
//! password `owner`, printing and changes not allowed. The seed comes from
//! the output path, so runs are reproducible; real callers must pass
//! random bytes. `password` opens an encrypted input. The harness
//! (`tests/harness/encrypt.mjs`) checks the output with qpdf and pdf.js.
use quire_pdf::{Document, EncryptMethod, Encryption, OpenOptions, Permissions, SaveOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let [_, input, output, method, xref, rest @ ..] = args.as_slice() else {
        return Err(
            "usage: encrypt_file <in.pdf> <out.pdf> <aes256|aes128> <stream|classic> [password]"
                .into(),
        );
    };
    let method = match method.as_str() {
        "aes256" => EncryptMethod::Aes256,
        "aes128" => EncryptMethod::Aes128,
        other => return Err(format!("unknown method {other}").into()),
    };
    let doc = Document::open(
        std::fs::read(input)?,
        OpenOptions {
            password: rest.first().cloned(),
            ..OpenOptions::default()
        },
    )?;
    let mut seed = [0u8; 32];
    for (i, b) in output.bytes().enumerate() {
        if let Some(s) = seed.get_mut(i % 32) {
            *s = s.rotate_left(3) ^ b;
        }
    }
    let bytes = doc.save(&SaveOptions {
        xref_stream: xref == "stream",
        encrypt: Some(Encryption {
            method,
            user_password: "user".into(),
            owner_password: Some("owner".into()),
            permissions: Permissions {
                print: false,
                modify: false,
                ..Permissions::default()
            },
            seed,
        }),
        ..SaveOptions::default()
    })?;
    std::fs::write(output, bytes)?;
    Ok(())
}
