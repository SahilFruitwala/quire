//! Slice 4c C ABI tests (#258): low-level PDF object API (D143).

use super::*;
use quire_pdf::{Dict, Name, Object, PdfString, wire};

#[test]
fn object_api_round_trip() {
    let doc = open(&fixture("classic.pdf"), None);

    // object_refs and page_ref
    let mut refs_buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_object_refs(doc, &raw mut refs_buf) };
    assert_eq!(s, QuireStatus::Ok);
    let refs_bytes = take(refs_buf);
    assert!(refs_bytes.len() >= 8 && refs_bytes.len().is_multiple_of(8));

    let (mut pnum, mut pgen) = (0u32, 0u32);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_ref(doc, 1, &raw mut pnum, &raw mut pgen) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(pnum > 0);

    // Read page dict via quire_object_wire
    let mut page_buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_object_wire(doc, pnum, pgen, &raw mut page_buf) };
    assert_eq!(s, QuireStatus::Ok);
    let page_obj = wire::decode(&take(page_buf), 64).unwrap();
    assert_eq!(
        page_obj
            .as_dict()
            .and_then(|d| d.get(b"Type"))
            .and_then(Object::as_name),
        Some(&b"Page"[..])
    );

    // Read trailer
    let mut tr_buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_trailer_wire(doc, &raw mut tr_buf) };
    assert_eq!(s, QuireStatus::Ok);
    let tr = wire::decode(&take(tr_buf), 64).unwrap();
    assert!(tr.as_dict().and_then(|d| d.get(b"Root")).is_some());

    // Add an Info dict and attach it to trailer /Info
    let mut info = Dict::new();
    info.insert(
        Name::from("Producer"),
        Object::String(PdfString {
            bytes: b"QuireObjTest".to_vec(),
            hex: false,
        }),
    );
    let mut info_wire = Vec::new();
    wire::encode(&Object::Dict(info), &mut info_wire);
    let mut info_num = 0u32;
    // SAFETY: live handle and valid slice/out pointer.
    let s = unsafe {
        quire_add_object_wire(doc, info_wire.as_ptr(), info_wire.len(), &raw mut info_num)
    };
    assert_eq!(s, QuireStatus::Ok);
    assert!(info_num > 0);

    // Replace that object via quire_set_object_wire
    let mut info2 = Dict::new();
    info2.insert(
        Name::from("Producer"),
        Object::String(PdfString {
            bytes: b"QuireObjUpdated".to_vec(),
            hex: false,
        }),
    );
    let mut info2_wire = Vec::new();
    wire::encode(&Object::Dict(info2), &mut info2_wire);
    // SAFETY: live handle and valid slice.
    let s =
        unsafe { quire_set_object_wire(doc, info_num, 0, info2_wire.as_ptr(), info2_wire.len()) };
    assert_eq!(s, QuireStatus::Ok);

    let mut ref_wire = Vec::new();
    wire::encode(&Object::Ref(ObjId::new(info_num, 0)), &mut ref_wire);
    // SAFETY: live handle and valid pointers.
    let s = unsafe {
        quire_set_trailer_entry(doc, c"Info".as_ptr(), ref_wire.as_ptr(), ref_wire.len())
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());

    // Add a new stream with encode=true and read it back decoded
    let mut sdict_wire = Vec::new();
    wire::encode(&Object::Dict(Dict::new()), &mut sdict_wire);
    let payload = b"hello stream world";
    let mut snum = 0u32;
    // SAFETY: live handle and valid pointers.
    let s = unsafe {
        quire_set_stream_wire(
            doc,
            0,
            0,
            sdict_wire.as_ptr(),
            sdict_wire.len(),
            payload.as_ptr(),
            payload.len(),
            true,
            true,
            &raw mut snum,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(snum > 0);

    let mut sdata = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_stream_data(doc, snum, 0, true, &raw mut sdata) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(take(sdata), payload);

    // Removing /Root is rejected.
    // SAFETY: live handle and valid C string.
    let s = unsafe { quire_set_trailer_entry(doc, c"Root".as_ptr(), ptr::null(), 0) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}
