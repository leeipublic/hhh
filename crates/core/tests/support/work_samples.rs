pub fn premiere(id: u32, start: i64, duration: i64) -> Vec<u8> {
    let end = start + duration;
    format!(r#"<PremiereData><Project ObjectRef="1"/><Project ObjectID="1"><Sequence ObjectURef="example"/></Project><VideoClipTrack ObjectUID="track"><ClipItems><TrackItems><TrackItem ObjectRef="{id}"/></TrackItems></ClipItems></VideoClipTrack><VideoClipTrackItem ObjectID="{id}"><ClipTrackItem><TrackItem><Start>{start}</Start><End>{end}</End></TrackItem><SubClip ObjectRef="6"/></ClipTrackItem></VideoClipTrackItem><SubClip ObjectID="6"><Clip ObjectRef="7"/></SubClip><VideoClip ObjectID="7"><Clip><ClipID>11111111-1111-4111-8111-111111111111</ClipID><InPoint>0</InPoint><OutPoint>{duration}</OutPoint></Clip></VideoClip></PremiereData>"#).into_bytes()
}

pub fn clip(alpha: i64, visible: i64, name: &str) -> Vec<u8> {
    clip_db(alpha, visible, name, &[3])
}
pub fn ordered_clip(order: &[i64]) -> Vec<u8> {
    clip_db(256, 1, "PRIVATE", order)
}
fn clip_db(alpha: i64, visible: i64, name: &str, order: &[i64]) -> Vec<u8> {
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE Canvas(CanvasRootFolder INTEGER);INSERT INTO Canvas VALUES(2);CREATE TABLE Layer(MainId INTEGER, LayerUuid TEXT,LayerName TEXT,LayerOpacity INTEGER, LayerVisibility INTEGER,LayerComposite INTEGER,LayerOffsetX INTEGER, LayerOffsetY INTEGER,LayerFirstChildIndex INTEGER, LayerNextIndex INTEGER,LayerFolder INTEGER);INSERT INTO Layer VALUES(2,'10000000-0000-0000-0000-000000000000','root',256,1,0,0,0,3,0,1);").unwrap();
    db.execute(
        "INSERT INTO Layer VALUES (3,'2000000000-0000-0000-0000-0000000000',?1,?2,?3,0,0,0,0,0,0)",
        rusqlite::params![name, alpha, visible],
    )
    .unwrap();
    db.execute(
        "UPDATE Layer SET LayerFirstChildIndex=? WHERE MainId=2",
        [order[0]],
    )
    .unwrap();
    for (i, &id) in order.iter().enumerate() {
        if id != 3 {
            db.execute(
                "INSERT INTO Layer VALUES(?1,?2,'other',256,1,0,0,0,0,0,0)",
                rusqlite::params![id, format!("{id}000000000-0000-0000-0000-0000000000")],
            )
            .unwrap();
        }
        db.execute(
            "UPDATE Layer SET LayerNextIndex=?1 WHERE MainId=?2",
            [order.get(i + 1).copied().unwrap_or(0), id],
        )
        .unwrap();
    }
    let bytes = db.serialize(rusqlite::MAIN_DB).unwrap();
    let mut out = b"CSFCHUNK".to_vec();
    for n in [112 + bytes.len() as u64, 24] {
        out.extend(n.to_be_bytes());
    }
    out.extend(b"CHNKHead");
    for n in [40u64, 256, 80, 16] {
        out.extend(n.to_be_bytes());
    }
    out.extend([0; 16]);
    out.extend(b"CHNKSQLi");
    out.extend((bytes.len() as u64).to_be_bytes());
    out.extend(bytes.iter());
    out.extend(b"CHNKFoot");
    out.extend([0; 8]);
    out
}

pub fn blend(x: f32, addr: u64) -> Vec<u8> {
    let mut dna = b"SDNANAME".to_vec();
    let names = [
        "*lib", "name[66]", "id", "loc[3]", "size[3]", "rotmode", "rot[3]",
    ];
    for (i, items) in [
        names.as_slice(),
        &["void", "char", "short", "float", "ID", "Object"],
    ]
    .iter()
    .enumerate()
    {
        if i > 0 {
            dna.extend(b"TYPE");
        }
        dna.extend((items.len() as u32).to_le_bytes());
        for name in *items {
            dna.extend(name.as_bytes());
            dna.push(0);
        }
        while !dna.len().is_multiple_of(4) {
            dna.push(0);
        }
    }
    dna.extend(b"TLEN");
    for n in [0u16, 1, 2, 4, 74, 112] {
        dna.extend(n.to_le_bytes());
    }
    dna.extend(b"STRC");
    dna.extend(2u32.to_le_bytes());
    for n in [4u16, 2, 0, 0, 1, 1, 5, 5, 4, 2, 3, 3, 3, 4, 2, 5, 3, 6] {
        dna.extend(n.to_le_bytes());
    }
    let mut obj = vec![0u8; 112];
    obj[8..17].copy_from_slice(b"OBPRIVATE");
    obj[74..78].copy_from_slice(&x.to_le_bytes());
    obj[98] = 1;
    let mut bytes = b"BLENDER-v405".to_vec();
    for (code, sdna, body) in [
        (b"OB\0\0", 1u32, obj),
        (b"DNA1", 0, dna),
        (b"ENDB", 0, vec![]),
    ] {
        bytes.extend(code);
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(addr.to_le_bytes());
        bytes.extend(sdna.to_le_bytes());
        bytes.extend(u32::from(!body.is_empty()).to_le_bytes());
        bytes.extend(body)
    }
    bytes
}

// Minimal AC1015 directory + one checksummed object-map entry. Corruption of
// either the table or object must suppress the drawing counts.
pub fn cad(code: u8) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u16 {
        let mut c = 0xc0c1u16;
        for b in bytes {
            c ^= u16::from(*b);
            for _ in 0..8 {
                c = (c >> 1) ^ if c & 1 == 1 { 0xa001 } else { 0 }
            }
        }
        c
    }
    let mut b = vec![0u8; 180];
    b[..6].copy_from_slice(b"AC1015");
    b[21] = 6;
    for i in 0..6 {
        b[25 + i * 9] = i as u8;
    }
    for (i, (p, n)) in [(100, 4), (104, 4), (167, 13)].into_iter().enumerate() {
        b[26 + 9 * i] = p;
        b[30 + 9 * i] = n;
    }
    let h = crc(&b[..79]);
    b[79..81].copy_from_slice(&h.to_le_bytes());
    b[81..97].copy_from_slice(&[
        0x95, 0xa0, 0x4e, 0x28, 0x99, 0x82, 0x1a, 0xe5, 0x5e, 0x41, 0xe0, 0x5f, 0x9d, 0x3a, 0x4d, 0,
    ]);
    let mut bits = format!("01{code:08b}");
    for byte in 80u32.to_le_bytes() {
        bits += &format!("{byte:08b}");
    }
    bits += "0000000100000001";
    bits += &"0".repeat(80 - bits.len());
    b[130] = 10;
    for (i, v) in bits.bytes().enumerate() {
        b[132 + i / 8] |= (v - b'0') << (7 - i % 8);
    }
    let h = crc(&b[130..142]);
    b[142..144].copy_from_slice(&h.to_le_bytes());
    b[167..172].copy_from_slice(&[0, 5, 1, 130, 1]);
    let h = crc(&b[167..172]);
    b[172..174].copy_from_slice(&h.to_be_bytes());
    b[174..178].copy_from_slice(&[0, 2, 1, 208]);
    b.truncate(178);
    b[48] = 11;
    let h = crc(&b[..79]);
    b[79..81].copy_from_slice(&h.to_le_bytes());
    b
}

pub fn ai(page: &str) -> Vec<u8> {
    let mut data = String::from("%PDF-1.5\n");
    let mut table = "xref\n0 6\n0000000000 65535 f \n".to_owned();
    for (i, body) in [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        "<</Contents 4 0 R/Type/Page/Parent 2 0 R/Thumb 5 0 R>>".to_owned(),
        format!("<</Length {}>>stream\n{page}\nendstream", page.len()),
        "<</Length 12>>stream\n0 0 1 2 re f\nendstream".to_owned(),
    ]
    .iter()
    .enumerate()
    {
        table += &format!("{:010} 00000 n \n", data.len());
        data += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let offset = data.len();
    format!("{data}{table}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{offset}\n%%EOF\n")
        .into_bytes()
}

pub fn modern_dwg(radius: f64) -> Vec<u8> {
    use opendwg::{
        Drawing,
        object::{Circle, EntityCommon, Line},
    };
    let mut d = Drawing::new();
    let layer = d.layers().next().unwrap().0;
    let model = d.model_space();
    d.add_entity(
        model,
        EntityCommon::new(layer),
        Line::new([0.; 3], [1., 2., 3.]).into(),
    )
    .unwrap();
    d.add_entity(
        model,
        EntityCommon::new(layer),
        Circle::new([4., 5., 0.], radius).into(),
    )
    .unwrap();
    d.to_bytes().unwrap()
}

pub fn compressed_blend(x: f32) -> Vec<u8> {
    zstd::encode_all(blend(x, 12).as_slice(), 3).unwrap()
}
