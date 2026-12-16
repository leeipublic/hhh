use hhh_core::watch::Tracker;
use std::{
    io::{Cursor, Write},
    time::{Duration, Instant},
};
use zip::{ZipWriter, write::SimpleFileOptions};

pub fn kra(v: u8) -> Vec<u8> {
    let mut bytes = vec![];
    let mut image = png::Encoder::new(&mut bytes, 2, 1);
    image.set_color(if v == 3 {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    if v == 2 {
        image
            .add_text_chunk("Comment".into(), "B-PRIVATE".into())
            .unwrap();
    }
    image
        .write_header()
        .unwrap()
        .write_image_data(&[v, 0, 0, 255, 0, 0, 0, 0][..if v == 3 { 6 } else { 8 }])
        .unwrap();
    let mut zip = ZipWriter::new(Cursor::new(vec![]));
    for (name, data) in [
        ("mimetype", b"application/x-krita".as_slice()),
        (
            "maindoc.xml",
            br#"<DOC xmlns="http://www.calligra.org/DTD/krita"><IMAGE name="work"/></DOC>"#,
        ),
        ("mergedimage.png", &bytes),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn save(tracker: &mut Tracker, path: &std::path::Path, v: u8) {
    let bytes = kra(v);
    std::fs::write(path, &bytes).unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    while tracker.rows().unwrap().len() <= v as usize {
        assert!(Instant::now() < until);
        tracker.tick(Duration::from_millis(40)).unwrap();
    }
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
