use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use lascaux_engine::{Command as Edit, Document, Rgba, Session, document_from_png, png_bytes};

fn sample_png() -> Vec<u8> {
    let mut document = Document::new(2, 2).unwrap();
    let id = document.layer_ids().next().unwrap();
    let pixels = [
        (
            0,
            0,
            Rgba {
                r: 10,
                g: 20,
                b: 30,
                a: 255,
            },
        ),
        (
            1,
            0,
            Rgba {
                r: 40,
                g: 50,
                b: 60,
                a: 255,
            },
        ),
        (
            0,
            1,
            Rgba {
                r: 70,
                g: 80,
                b: 90,
                a: 200,
            },
        ),
        (
            1,
            1,
            Rgba {
                r: 100,
                g: 110,
                b: 120,
                a: 255,
            },
        ),
    ];
    for (x, y, pixel) in pixels {
        document.set_pixel(id, x, y, pixel).unwrap();
    }
    png_bytes(&document).unwrap()
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lascaux-cli-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_sample(dir: &Path) -> Vec<u8> {
    let bytes = sample_png();
    fs::write(dir.join("in.png"), &bytes).unwrap();
    bytes
}

fn lascaux(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lascaux-cli"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn session_png(input: &[u8], commands: &[Edit]) -> Vec<u8> {
    let mut session = Session::new(document_from_png(input).unwrap());
    for command in commands {
        session.execute(command.clone()).unwrap();
    }
    png_bytes(session.document()).unwrap()
}

fn assert_matches(dir: &Path, source: &[u8], args: &[&str], commands: &[Edit]) {
    let output = lascaux(dir, args);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    let written = fs::read(dir.join("out.png")).unwrap();
    assert_eq!(written, session_png(source, commands));
}

#[test]
fn resize_output_matches_session_png() {
    let scratch = Scratch::new("resize");
    let source = write_sample(scratch.path());
    assert_matches(
        scratch.path(),
        &source,
        &[
            "resize", "in.png", "--width", "1", "--height", "1", "-o", "out.png",
        ],
        &[Edit::Resize {
            width: 1,
            height: 1,
        }],
    );
}

#[test]
fn rotate_output_matches_session_png() {
    let scratch = Scratch::new("rotate");
    let source = write_sample(scratch.path());
    assert_matches(
        scratch.path(),
        &source,
        &["rotate", "in.png", "--degrees", "90", "-o", "out.png"],
        &[Edit::Rotate { degrees: 90.0 }],
    );
}

#[test]
fn blur_output_matches_session_png() {
    let scratch = Scratch::new("blur");
    let source = write_sample(scratch.path());
    assert_matches(
        scratch.path(),
        &source,
        &["blur", "in.png", "--radius", "1", "-o", "out.png"],
        &[Edit::GaussianBlur { radius: 1.0 }],
    );
}

#[test]
fn execute_json_matches_session_png() {
    let scratch = Scratch::new("execute");
    let source = write_sample(scratch.path());
    assert_matches(
        scratch.path(),
        &source,
        &[
            "execute",
            "in.png",
            "--command",
            r#"{"type":"resize","width":1,"height":1}"#,
            "-o",
            "out.png",
        ],
        &[Edit::Resize {
            width: 1,
            height: 1,
        }],
    );
}

#[test]
fn workflow_rotate_and_blur_matches_session_png() {
    let scratch = Scratch::new("workflow");
    let source = write_sample(scratch.path());
    fs::write(
        scratch.path().join("workflow.json"),
        r#"{
  "input": "in.png",
  "commands": [
    { "type": "rotate", "degrees": 90 },
    { "type": "gaussian_blur", "radius": 1.0 }
  ],
  "output": "out.png"
}
"#,
    )
    .unwrap();
    assert_matches(
        scratch.path(),
        &source,
        &["run", "workflow.json"],
        &[
            Edit::Rotate { degrees: 90.0 },
            Edit::GaussianBlur { radius: 1.0 },
        ],
    );
}

#[test]
fn resize_zero_width_does_not_create_output() {
    let scratch = Scratch::new("zero-width");
    let source = write_sample(scratch.path());
    let output = lascaux(
        scratch.path(),
        &[
            "resize", "in.png", "--width", "0", "--height", "1", "-o", "out.png",
        ],
    );
    let reason = Session::new(document_from_png(&source).unwrap())
        .execute(Edit::Resize {
            width: 0,
            height: 1,
        })
        .unwrap_err()
        .to_string();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim_end(), reason);
    assert!(!scratch.path().join("out.png").exists());
}

#[test]
fn layer_command_png_matches_session_png() {
    let scratch = Scratch::new("layer-execute");
    let source = write_sample(scratch.path());
    let id = Session::new(document_from_png(&source).unwrap())
        .document()
        .layer_ids()
        .next()
        .unwrap()
        .raw();
    let opacity = format!(r#"{{"type":"set_layer_opacity","id":{id},"opacity":0.5}}"#);
    let hide = format!(r#"{{"type":"set_layer_visibility","id":{id},"visible":false}}"#);
    assert_matches(
        scratch.path(),
        &source,
        &["execute", "in.png", "--command", &opacity, "-o", "out.png"],
        &[Edit::SetLayerOpacity {
            id: lascaux_engine::LayerId::from_raw(id),
            opacity: 0.5,
        }],
    );
    let _ = fs::remove_file(scratch.path().join("out.png"));
    assert_matches(
        scratch.path(),
        &source,
        &["execute", "in.png", "--command", &hide, "-o", "out.png"],
        &[Edit::SetLayerVisibility {
            id: lascaux_engine::LayerId::from_raw(id),
            visible: false,
        }],
    );
}

#[test]
fn layer_workflow_matches_session_png_and_layers_lists_the_stack() {
    let scratch = Scratch::new("layer-workflow");
    let source = write_sample(scratch.path());
    let mut probe = Session::new(document_from_png(&source).unwrap());
    probe.execute(Edit::AddLayer).unwrap();
    let top = probe.document().layer_ids().last().unwrap();
    let commands = [
        Edit::AddLayer,
        Edit::SetLayerOpacity {
            id: top,
            opacity: 0.5,
        },
        Edit::SetLayerVisibility {
            id: top,
            visible: false,
        },
    ];
    let add = r#"{"type":"add_layer"}"#;
    let opacity = format!(
        r#"{{"type":"set_layer_opacity","id":{},"opacity":0.5}}"#,
        top.raw()
    );
    let hide = format!(
        r#"{{"type":"set_layer_visibility","id":{},"visible":false}}"#,
        top.raw()
    );
    let workflow = serde_json::json!({
        "input": "in.png",
        "commands": [
            { "type": "add_layer" },
            { "type": "set_layer_opacity", "id": top.raw(), "opacity": 0.5 },
            { "type": "set_layer_visibility", "id": top.raw(), "visible": false }
        ],
        "output": "out.png"
    });
    fs::write(
        scratch.path().join("workflow.json"),
        serde_json::to_string(&workflow).unwrap(),
    )
    .unwrap();
    assert_matches(
        scratch.path(),
        &source,
        &["run", "workflow.json"],
        &commands,
    );

    let output = lascaux(
        scratch.path(),
        &[
            "layers",
            "in.png",
            "--command",
            add,
            "--command",
            &opacity,
            "--command",
            &hide,
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let listed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut session = Session::new(document_from_png(&source).unwrap());
    for command in commands {
        session.execute(command).unwrap();
    }
    let layers = listed["layers"].as_array().unwrap();
    let ids: Vec<_> = session.document().layer_ids().collect();
    assert_eq!(layers.len(), ids.len());
    for (entry, id) in layers.iter().zip(ids) {
        let index = entry["index"].as_u64().unwrap();
        assert_eq!(entry["id"].as_u64().unwrap(), id.raw());
        assert_eq!(
            entry["name"].as_str().unwrap(),
            session.document().layer_name(id).unwrap()
        );
        assert_eq!(
            entry["visible"].as_bool().unwrap(),
            session.document().is_visible(id).unwrap()
        );
        let opacity = entry["opacity"].as_f64().unwrap() as f32;
        assert_eq!(opacity, session.document().opacity(id).unwrap().value());
        assert_eq!(
            index,
            session
                .document()
                .layer_ids()
                .position(|layer| layer == id)
                .unwrap() as u64
        );
    }
}

#[test]
fn delete_only_layer_leaves_no_output() {
    let scratch = Scratch::new("delete-last");
    let source = write_sample(scratch.path());
    let id = Session::new(document_from_png(&source).unwrap())
        .document()
        .layer_ids()
        .next()
        .unwrap();
    let command = format!(r#"{{"type":"delete_layer","id":{}}}"#, id.raw());
    let output = lascaux(
        scratch.path(),
        &["execute", "in.png", "--command", &command, "-o", "out.png"],
    );
    let reason = Session::new(document_from_png(&source).unwrap())
        .execute(Edit::DeleteLayer { id })
        .unwrap_err()
        .to_string();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains(&reason));
    assert!(!scratch.path().join("out.png").exists());
}

#[test]
fn failed_second_command_does_not_create_output() {
    let scratch = Scratch::new("partial");
    let source = write_sample(scratch.path());
    fs::write(
        scratch.path().join("workflow.json"),
        r#"{
  "input": "in.png",
  "commands": [
    { "type": "resize", "width": 1, "height": 1 },
    { "type": "rotate", "degrees": 45 }
  ],
  "output": "out.png"
}
"#,
    )
    .unwrap();
    let mut session = Session::new(document_from_png(&source).unwrap());
    session
        .execute(Edit::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    let reason = session
        .execute(Edit::Rotate { degrees: 45.0 })
        .unwrap_err()
        .to_string();
    let output = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim_end(), reason);
    assert!(!scratch.path().join("out.png").exists());
}
