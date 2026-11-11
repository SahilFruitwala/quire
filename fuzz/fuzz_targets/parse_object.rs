#![no_main]
//! Lexer + parser must never panic, in lenient or strict mode, on any input.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Diagnostics, Limits, Parser};

fuzz_target!(|data: &[u8]| {
    let limits = Limits { max_nesting_depth: 64, ..Limits::default() };
    for strict in [false, true] {
        let mut diag = Diagnostics::new(strict, 8);
        let mut p = Parser::new(data, &limits, &mut diag);
        // Treat the input both as an indirect object and as a run of direct objects.
        let _ = p.parse_indirect(0, &mut |_| Some(4));
        p.set_pos(0);
        for _ in 0..64 {
            let before = p.pos();
            if p.parse_object().is_err() || p.pos() == before {
                break;
            }
        }
    }
});
