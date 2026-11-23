#![cfg(feature = "alloc")]

use predsync_compiler::parse_schema;
use predsync_core::encoder::{FieldKind, make_field_info};

fn schema() -> predsync_schema::SchemaSet {
    let yaml = r#"
name: M
id: 1
enums:
  - name: E
    variants: [A, B, C]
fields:
  - { name: b, type: bool }
  - { name: u8, type: u8 }
  - { name: u16, type: u16 }
  - { name: u32, type: u32 }
  - { name: u64, type: u64 }
  - { name: i8, type: i8 }
  - { name: i16, type: i16 }
  - { name: i32, type: i32 }
  - { name: i64, type: i64 }
  - { name: f32, type: f32 }
  - { name: f64, type: f64 }
  - { name: q, type: u16, quantise: 0.1, range: [0, 10], tolerance: {abs: 0.1}, predictor: {kind: linear, window: 4}, refresh: 10, reset: 20 }
  - { name: s, type: string, max_len: 32 }
  - { name: l, type: "list[u8]", max_len: 8 }
  - { name: e, type: "E" }
"#;
    parse_schema(yaml).unwrap().set
}

#[test]
fn descriptor_parity_all_field_kinds() {
    let set = schema();
    let schema_ref = set.as_schema_ref();
    let msg = &schema_ref.messages.as_slice()[0];
    let infos: Vec<_> = msg
        .fields
        .as_slice()
        .iter()
        .map(|f| make_field_info(msg, f).unwrap())
        .collect();

    assert_eq!(infos[0].kind, FieldKind::Bool);
    assert_eq!(infos[0].width, 1);
    assert_eq!(infos[1].kind, FieldKind::Numeric);
    assert_eq!(infos[1].width, 8);
    assert_eq!(infos[2].width, 16);
    assert_eq!(infos[3].width, 32);
    assert_eq!(infos[4].width, 64);
    assert_eq!(infos[5].width, 8);
    assert_eq!(infos[6].width, 16);
    assert_eq!(infos[7].width, 32);
    assert_eq!(infos[8].width, 64);
    assert_eq!(infos[9].width, 32);
    assert_eq!(infos[10].width, 64);

    let q = &infos[11];
    assert_eq!(q.kind, FieldKind::Numeric);
    assert!(q.quant.is_some());
    assert!(q.tolerance.is_some());
    assert_eq!(q.slot_ty, Some(predsync_core::slot::ScalarType::U16));

    let s = &infos[12];
    assert_eq!(s.kind, FieldKind::Str);
    assert_eq!(s.width, 0);

    let l = &infos[13];
    assert_eq!(l.kind, FieldKind::List);
    let el = l.element.as_ref().unwrap();
    assert_eq!(el.kind, FieldKind::Numeric);
    assert_eq!(el.width, 8);
    assert_eq!(el.slot_ty, Some(predsync_core::slot::ScalarType::U8));

    let e = &infos[14];
    assert_eq!(e.kind, FieldKind::Enum);
    assert_eq!(e.width, 2); // 3 variants -> 2 bits
}
