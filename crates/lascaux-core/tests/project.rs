use std::io::{Cursor, Write};

use lascaux_core::{
    Document, LayerId, Opacity, ProjectError, Rgba, document_from_project, png_bytes, project_bytes,
};
use zip::CompressionMethod;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    Rgba { r, g, b, a }
}

fn only_layer(doc: &Document) -> LayerId {
    let mut ids = doc.layer_ids();
    let id = ids.next().unwrap();
    assert!(ids.next().is_none());
    id
}

fn layer_png(pixel: Rgba) -> Vec<u8> {
    let mut doc = Document::new(1, 1).unwrap();
    let id = only_layer(&doc);
    doc.set_pixel(id, 0, 0, pixel).unwrap();
    png_bytes(&doc).unwrap()
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn manifest(body: &str) -> Vec<u8> {
    body.as_bytes().to_vec()
}

#[test]
fn project_round_trip_keeps_hidden_pixels_opacity_names_and_ids() {
    let mut doc = Document::new(2, 1).unwrap();
    let bottom = only_layer(&doc);
    let hidden = rgba(12, 34, 56, 0);
    doc.set_pixel(bottom, 0, 0, hidden).unwrap();
    doc.set_pixel(bottom, 1, 0, rgba(1, 2, 3, 4)).unwrap();
    doc.rename_layer(bottom, "Under").unwrap();
    doc.set_visible(bottom, false).unwrap();
    let top = doc.add_layer();
    doc.rename_layer(top, "Over").unwrap();
    doc.set_opacity(top, Opacity::new(1.0 / 3.0).unwrap())
        .unwrap();
    doc.set_pixel(top, 0, 0, rgba(9, 8, 7, 255)).unwrap();
    let removed = doc.add_layer();
    doc.delete_layer(removed).unwrap();
    let next_id = doc.next_layer_id();
    assert!(next_id > removed.raw());

    let bytes = project_bytes(&doc).unwrap();
    let opened = document_from_project(&bytes).unwrap();
    assert_eq!(opened.width(), 2);
    assert_eq!(opened.height(), 1);
    assert_eq!(opened.next_layer_id(), next_id);
    let ids: Vec<_> = opened.layer_ids().collect();
    assert_eq!(ids, vec![bottom, top]);
    assert_eq!(opened.layer_name(bottom).unwrap(), "Under");
    assert!(!opened.is_visible(bottom).unwrap());
    assert_eq!(opened.pixel(bottom, 0, 0).unwrap(), Some(hidden));
    assert_eq!(opened.pixel(bottom, 1, 0).unwrap(), Some(rgba(1, 2, 3, 4)));
    assert_eq!(opened.layer_name(top).unwrap(), "Over");
    assert!(opened.is_visible(top).unwrap());
    assert_eq!(
        opened.opacity(top).unwrap().value(),
        Opacity::new(1.0 / 3.0).unwrap().value()
    );
    assert_eq!(opened.pixel(top, 0, 0).unwrap(), Some(rgba(9, 8, 7, 255)));

    let mut resumed = opened;
    let added = resumed.add_layer();
    assert_ne!(added, removed);
    assert_eq!(added.raw(), next_id);
}

#[test]
fn malformed_and_oversized_projects_are_rejected() {
    let png = layer_png(rgba(1, 2, 3, 4));
    let ok = archive(&[
        (
            "manifest.json",
            &manifest(
                r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1.0,"file":"layers/1.png"}]}"#,
            ),
        ),
        ("layers/1.png", &png),
    ]);
    assert!(document_from_project(&ok).is_ok());

    let cases: Vec<(Vec<u8>, ProjectError)> = vec![
        (b"not a project".to_vec(), ProjectError::Malformed),
        (b"PK".to_vec(), ProjectError::Malformed),
        (
            archive(&[("manifest.json", b"{"), ("layers/1.png", &png)]),
            ProjectError::Malformed,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":2,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::UnsupportedVersion,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgb8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::Malformed,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"extra":true,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::Malformed,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
                ("notes.txt", b"hi"),
            ]),
            ProjectError::Malformed,
        ),
        (
            archive(&[("layers/../../etc/passwd", b"x")]),
            ProjectError::Malformed,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"../1.png"}]}"#,
                    ),
                ),
                ("../1.png", &png),
            ]),
            ProjectError::Malformed,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":1,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::InvalidLayer,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::InvalidLayer,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1.5,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::InvalidLayer,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":0,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::InvalidCanvas,
        ),
        (
            archive(&[
                (
                    "manifest.json",
                    &manifest(
                        r#"{"format_version":1,"width":8000,"height":8001,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
                    ),
                ),
                ("layers/1.png", &png),
            ]),
            ProjectError::InvalidCanvas,
        ),
        (declared_size_bomb(), ProjectError::TooLarge),
    ];
    for (bytes, error) in cases {
        assert_eq!(document_from_project(&bytes).unwrap_err(), error);
    }

    let gray = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0,
        0, 0, 0, 58, 126, 155, 85, 0, 0, 0, 13, 73, 68, 65, 84, 120, 1, 1, 2, 0, 253, 255, 0, 127,
        0, 129, 0, 128, 124, 75, 108, 163, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let wrong_color = archive(&[
        (
            "manifest.json",
            &manifest(
                r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
            ),
        ),
        ("layers/1.png", &gray),
    ]);
    assert_eq!(
        document_from_project(&wrong_color).unwrap_err(),
        ProjectError::InvalidLayer
    );

    let mut wide = Document::new(2, 1).unwrap();
    let id = only_layer(&wide);
    wide.set_pixel(id, 0, 0, rgba(1, 0, 0, 255)).unwrap();
    let wide_png = png_bytes(&wide).unwrap();
    let wrong_size = archive(&[
        (
            "manifest.json",
            &manifest(
                r#"{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":2,"layers":[{"id":1,"name":"Layer 1","visible":true,"opacity":1,"file":"layers/1.png"}]}"#,
            ),
        ),
        ("layers/1.png", &wide_png),
    ]);
    assert_eq!(
        document_from_project(&wrong_size).unwrap_err(),
        ProjectError::InvalidCanvas
    );
}

#[test]
fn too_many_layers_is_too_large() {
    let png = layer_png(rgba(0, 0, 0, 0));
    let mut layers = Vec::new();
    let mut files = Vec::new();
    for id in 1..=129 {
        layers.push(format!(
            r#"{{"id":{id},"name":"L{id}","visible":true,"opacity":1,"file":"layers/{id}.png"}}"#
        ));
        files.push((format!("layers/{id}.png"), png.clone()));
    }
    let body = format!(
        r#"{{"format_version":1,"width":1,"height":1,"pixel_format":"rgba8","next_layer_id":130,"layers":[{}]}}"#,
        layers.join(",")
    );
    let mut entries = vec![("manifest.json".to_string(), body.into_bytes())];
    entries.extend(files);
    let borrowed: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    assert_eq!(
        document_from_project(&archive(&borrowed)).unwrap_err(),
        ProjectError::TooLarge
    );
}

fn declared_size_bomb() -> Vec<u8> {
    let name = b"manifest.json";
    let data = b"{";
    let declared = (512 * 1024 * 1024 + 1) as u32;
    let mut local = Vec::new();
    local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    local.extend_from_slice(&20u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u32.to_le_bytes());
    local.extend_from_slice(&(data.len() as u32).to_le_bytes());
    local.extend_from_slice(&declared.to_le_bytes());
    local.extend_from_slice(&(name.len() as u16).to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(name);
    local.extend_from_slice(data);

    let mut central = Vec::new();
    central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    central.extend_from_slice(&20u16.to_le_bytes());
    central.extend_from_slice(&20u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u32.to_le_bytes());
    central.extend_from_slice(&(data.len() as u32).to_le_bytes());
    central.extend_from_slice(&declared.to_le_bytes());
    central.extend_from_slice(&(name.len() as u16).to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u32.to_le_bytes());
    central.extend_from_slice(&0u32.to_le_bytes());
    central.extend_from_slice(name);

    let central_offset = local.len() as u32;
    let central_len = central.len() as u32;
    let mut out = local;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&central_len.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
