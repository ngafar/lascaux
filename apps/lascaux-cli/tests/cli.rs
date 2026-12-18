use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use lascaux_engine::{
    Command as Edit, Document, Rgba, Session, document_from_png, document_from_project, png_bytes,
    project_bytes,
};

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
fn execute_rejects_unknown_missing_and_duplicate_fields() {
    let scratch = Scratch::new("strict-execute");
    write_sample(scratch.path());
    let cases = [
        (
            r#"{"type":"resize","width":1,"height":1,"mode":"nearest"}"#,
            "unknown field `mode`",
        ),
        (r#"{"type":"resize","width":1}"#, "missing field `height`"),
        (
            r#"{"type":"resize","width":1,"width":2,"height":1}"#,
            "duplicate field `width`",
        ),
        (r#"{"type":"undo","steps":1}"#, "unknown field `steps`"),
        (
            r#"{"type":"insert_raster_layer","above":0,"x":0,"y":0,"width":1,"height":1,"pixels":[[0,0,0,255]],"name":"Dot","extra":1}"#,
            "unknown field `extra`",
        ),
    ];
    for (json, reason) in cases {
        let output = lascaux(
            scratch.path(),
            &["execute", "in.png", "--command", json, "-o", "out.png"],
        );
        assert!(!output.status.success(), "{json}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{json}: {stderr}");
        assert!(!scratch.path().join("out.png").exists());
    }
}

#[test]
fn workflow_rejects_unknown_missing_and_duplicate_fields() {
    let scratch = Scratch::new("strict-workflow");
    write_sample(scratch.path());
    let cases = [
        (
            r#"{"input":"in.png","commands":[],"output":"out.png","extra":1}"#,
            "unknown field `extra`",
        ),
        (
            r#"{"input":"in.png","commands":[]}"#,
            "missing field `output`",
        ),
        (
            r#"{"input":"in.png","commands":[{"type":"resize","width":1,"width":2,"height":1}],"output":"out.png"}"#,
            "duplicate field `width`",
        ),
        (
            r#"{"input":"in.png","commands":[{"type":"undo","steps":1}],"output":"out.png"}"#,
            "unknown field `steps`",
        ),
    ];
    for (workflow, reason) in cases {
        fs::write(scratch.path().join("workflow.json"), workflow).unwrap();
        let output = lascaux(scratch.path(), &["run", "workflow.json"]);
        assert!(!output.status.success(), "{workflow}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{workflow}: {stderr}");
        assert!(!scratch.path().join("out.png").exists());
    }
}

#[test]
fn workflow_rejects_a_positional_array() {
    let scratch = Scratch::new("workflow-positional-array");
    write_sample(scratch.path());
    // A workflow must be a JSON object. The positional array form is not part
    // of the wire contract, so it is rejected before any field is read.
    fs::write(
        scratch.path().join("workflow.json"),
        r#"["in.png", [{"type":"undo"}], "out.png"]"#,
    )
    .unwrap();
    let output = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid type: sequence, expected a workflow object"),
        "{stderr}"
    );
    assert!(!scratch.path().join("out.png").exists());
}

#[test]
fn workflow_rejects_trailing_garbage() {
    let scratch = Scratch::new("workflow-trailing-garbage");
    write_sample(scratch.path());
    // A workflow is a single JSON object. Anything after the closing brace is
    // trailing garbage and must be rejected rather than silently ignored.
    fs::write(
        scratch.path().join("workflow.json"),
        r#"{"input":"in.png","commands":[],"output":"out.png"} trailing garbage"#,
    )
    .unwrap();
    let output = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("trailing characters"), "{stderr}");
    assert!(!scratch.path().join("out.png").exists());
}

#[test]
fn workflow_rejects_concatenated_objects() {
    let scratch = Scratch::new("workflow-concatenated");
    write_sample(scratch.path());
    // Two JSON objects in a row are not one workflow; the second object is
    // trailing input and must be rejected.
    fs::write(
        scratch.path().join("workflow.json"),
        r#"{"input":"in.png","commands":[],"output":"out.png"}{"input":"in.png","commands":[],"output":"out.png"}"#,
    )
    .unwrap();
    let output = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("trailing characters"), "{stderr}");
    assert!(!scratch.path().join("out.png").exists());
}

#[test]
fn workflow_accepts_trailing_whitespace() {
    let scratch = Scratch::new("workflow-trailing-whitespace");
    let source = write_sample(scratch.path());
    // A file that ends in newlines and spaces is valid; trailing whitespace is
    // not trailing garbage.
    fs::write(
        scratch.path().join("workflow.json"),
        "{\n  \"input\": \"in.png\",\n  \"commands\": [],\n  \"output\": \"out.png\"\n}\n\t  \n",
    )
    .unwrap();
    assert_matches(scratch.path(), &source, &["run", "workflow.json"], &[]);
}

#[test]
fn execute_and_workflow_reject_the_same_bad_command() {
    let scratch = Scratch::new("strict-parity");
    write_sample(scratch.path());
    let command = r#"{"type":"paint_stroke","id":1,"tool":"eraser","color":[0,0,0],"size":1,"opacity":1,"points":[[0.5,0.5]]}"#;
    let execute = lascaux(
        scratch.path(),
        &["execute", "in.png", "--command", command, "-o", "out.png"],
    );
    fs::write(
        scratch.path().join("workflow.json"),
        format!(r#"{{"input":"in.png","commands":[{command}],"output":"out.png"}}"#),
    )
    .unwrap();
    let workflow = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(!execute.status.success());
    assert!(!workflow.status.success());
    assert!(execute.stdout.is_empty());
    assert!(workflow.stdout.is_empty());
    assert!(!scratch.path().join("out.png").exists());
    // Both paths report the same reason, minus the wrapper and the position,
    // which differs because the command sits at another offset in a workflow.
    let reason = |stderr: &[u8]| {
        String::from_utf8_lossy(stderr)
            .trim_end()
            .trim_start_matches("invalid command json: ")
            .trim_start_matches("invalid workflow json: ")
            .split(" at line ")
            .next()
            .unwrap()
            .to_string()
    };
    let expected = "an eraser stroke does not accept color";
    assert_eq!(reason(&execute.stderr), expected);
    assert_eq!(reason(&workflow.stderr), expected);
}

#[test]
fn workflow_runs_parameterless_undo_and_redo() {
    let scratch = Scratch::new("undo-redo-workflow");
    let source = write_sample(scratch.path());
    fs::write(
        scratch.path().join("workflow.json"),
        r#"{
  "input": "in.png",
  "commands": [
    { "type": "add_layer" },
    { "type": "undo" },
    { "type": "redo" },
    { "type": "undo" }
  ],
  "output": "out.png"
}
"#,
    )
    .unwrap();
    assert_matches(scratch.path(), &source, &["run", "workflow.json"], &[]);
}

#[test]
fn workflow_insert_raster_layer_accepts_opacity() {
    let scratch = Scratch::new("workflow-raster-opacity");
    let source = write_sample(scratch.path());
    let opened = document_from_png(&source).unwrap();
    let bottom = opened.layer_ids().next().unwrap();
    let workflow = format!(
        r#"{{
  "input": "in.png",
  "commands": [
    {{
      "type": "insert_raster_layer",
      "above": {},
      "x": 0,
      "y": 0,
      "width": 1,
      "height": 1,
      "pixels": [[200, 100, 50, 255]],
      "name": "Dot",
      "opacity": 0.5
    }}
  ],
  "output": "out.png"
}}
"#,
        bottom.raw(),
    );
    fs::write(scratch.path().join("workflow.json"), workflow).unwrap();
    assert_matches(
        scratch.path(),
        &source,
        &["run", "workflow.json"],
        &[Edit::InsertRasterLayer {
            above: bottom,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            pixels: vec![[200, 100, 50, 255]],
            name: "Dot".into(),
            opacity: 0.5,
        }],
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
fn paint_stroke_json_matches_session_png() {
    let scratch = Scratch::new("paint-stroke");
    let source = write_sample(scratch.path());
    let id = Session::new(document_from_png(&source).unwrap())
        .document()
        .layer_ids()
        .next()
        .unwrap()
        .raw();
    let command = format!(
        r#"{{"type":"paint_stroke","id":{id},"tool":"brush","color":[0,128,255],"size":1,"opacity":1,"points":[[0.5,0.5],[1.5,0.5]]}}"#
    );
    assert_matches(
        scratch.path(),
        &source,
        &["execute", "in.png", "--command", &command, "-o", "out.png"],
        &[Edit::PaintStroke {
            id: lascaux_engine::LayerId::from_raw(id),
            tool: lascaux_engine::StrokeTool::Brush,
            color: Some([0, 128, 255]),
            size: 1.0,
            opacity: 1.0,
            points: vec![[0.5, 0.5], [1.5, 0.5]],
        }],
    );
}

#[test]
fn workflow_select_rectangle_then_paint_changes_only_inside() {
    let scratch = Scratch::new("select-paint");
    let source = write_sample(scratch.path());
    let opened = document_from_png(&source).unwrap();
    let id = opened.layer_ids().next().unwrap();
    let workflow = format!(
        r#"{{
  "input": "in.png",
  "commands": [
    {{ "type": "select_rectangle", "x": 0, "y": 0, "width": 1, "height": 1, "mode": "replace" }},
    {{
      "type": "paint_stroke",
      "id": {raw},
      "tool": "brush",
      "color": [0, 255, 0],
      "size": 1.0,
      "opacity": 1.0,
      "points": [[0.5, 0.5], [1.5, 0.5], [0.5, 1.5], [1.5, 1.5]]
    }}
  ],
  "output": "out.png"
}}
"#,
        raw = id.raw(),
    );
    fs::write(scratch.path().join("workflow.json"), workflow).unwrap();
    let output = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let painted = document_from_png(&fs::read(scratch.path().join("out.png")).unwrap()).unwrap();
    let painted_id = painted.layer_ids().next().unwrap();
    let green = Rgba {
        r: 0,
        g: 255,
        b: 0,
        a: 255,
    };
    assert_eq!(painted.pixel(painted_id, 0, 0).unwrap(), Some(green));
    for (x, y) in [(1, 0), (0, 1), (1, 1)] {
        assert_eq!(
            painted.pixel(painted_id, x, y).unwrap(),
            opened.pixel(id, x, y).unwrap()
        );
    }
}

#[test]
fn workflow_select_only_keeps_the_input_pixels() {
    let scratch = Scratch::new("select-only");
    let source = write_sample(scratch.path());
    let opened = document_from_png(&source).unwrap();
    let id = opened.layer_ids().next().unwrap();
    fs::write(
        scratch.path().join("workflow.json"),
        r#"{
  "input": "in.png",
  "commands": [
    { "type": "select_rectangle", "x": 0, "y": 0, "width": 1, "height": 1, "mode": "replace" }
  ],
  "output": "out.png"
}
"#,
    )
    .unwrap();
    let output = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let written = document_from_png(&fs::read(scratch.path().join("out.png")).unwrap()).unwrap();
    let written_id = written.layer_ids().next().unwrap();
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        assert_eq!(
            written.pixel(written_id, x, y).unwrap(),
            opened.pixel(id, x, y).unwrap()
        );
    }
}

#[test]
fn a_painted_stroke_reopens_from_lascaux_with_the_same_pixels() {
    let scratch = Scratch::new("paint-project");
    let source = write_sample(scratch.path());
    let mut probe = Session::new(document_from_png(&source).unwrap());
    let bottom = probe.document().layer_ids().next().unwrap();
    probe.execute(Edit::AddLayer).unwrap();
    let top = probe.document().layer_ids().last().unwrap();
    let workflow = serde_json::json!({
        "input": "in.png",
        "commands": [
            { "type": "add_layer" },
            {
                "type": "paint_stroke",
                "id": top.raw(),
                "tool": "brush",
                "color": [0, 128, 255],
                "size": 1.0,
                "opacity": 1.0,
                "points": [[0.5, 0.5], [1.5, 0.5]]
            }
        ],
        "output": "painted.lascaux"
    });
    fs::write(
        scratch.path().join("workflow.json"),
        serde_json::to_string(&workflow).unwrap(),
    )
    .unwrap();
    let saved = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert_ok(&saved);

    let mut session = Session::new(document_from_png(&source).unwrap());
    session.execute(Edit::AddLayer).unwrap();
    session
        .execute(Edit::PaintStroke {
            id: top,
            tool: lascaux_engine::StrokeTool::Brush,
            color: Some([0, 128, 255]),
            size: 1.0,
            opacity: 1.0,
            points: vec![[0.5, 0.5], [1.5, 0.5]],
        })
        .unwrap();
    let reopened = open_saved(&scratch.path().join("painted.lascaux"));
    assert_same_document(session.document(), &reopened);
    for y in 0..2 {
        for x in 0..2 {
            assert_eq!(
                reopened.pixel(bottom, x, y).unwrap(),
                document_from_png(&source)
                    .unwrap()
                    .pixel(bottom, x, y)
                    .unwrap()
            );
        }
    }
    assert_ne!(reopened.pixel(top, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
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

fn assert_ok(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn open_saved(path: &Path) -> Document {
    let bytes = fs::read(path).unwrap();
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap();
    if ext.eq_ignore_ascii_case("png") {
        document_from_png(&bytes).unwrap()
    } else {
        document_from_project(&bytes).unwrap()
    }
}

fn assert_same_document(left: &Document, right: &Document) {
    assert_eq!(left.width(), right.width());
    assert_eq!(left.height(), right.height());
    assert_eq!(left.next_layer_id(), right.next_layer_id());
    let ids: Vec<_> = left.layer_ids().collect();
    assert_eq!(ids, right.layer_ids().collect::<Vec<_>>());
    for id in ids {
        assert_eq!(left.layer_name(id).unwrap(), right.layer_name(id).unwrap());
        assert_eq!(left.is_visible(id).unwrap(), right.is_visible(id).unwrap());
        assert_eq!(left.opacity(id).unwrap(), right.opacity(id).unwrap());
        for y in 0..left.height() {
            for x in 0..left.width() {
                assert_eq!(
                    left.pixel(id, x, y).unwrap(),
                    right.pixel(id, x, y).unwrap()
                );
            }
        }
    }
}

#[test]
fn saved_project_keeps_hidden_layer_pixels_across_invocations() {
    let scratch = Scratch::new("project-invocations");
    let source = write_sample(scratch.path());
    let opened = document_from_png(&source).unwrap();
    let base_id = opened.layer_ids().next().unwrap();

    let created = lascaux(
        scratch.path(),
        &[
            "execute",
            "in.png",
            "--command",
            r#"{"type":"add_layer"}"#,
            "-o",
            "art.lascaux",
        ],
    );
    assert_ok(&created);
    assert!(created.stdout.is_empty());
    let mut first = Session::new(document_from_png(&source).unwrap());
    first.execute(Edit::AddLayer).unwrap();
    let saved = open_saved(&scratch.path().join("art.lascaux"));
    assert_same_document(first.document(), &saved);
    let top = saved.layer_ids().last().unwrap();

    let workflow = serde_json::json!({
        "input": "art.lascaux",
        "commands": [
            { "type": "set_layer_visibility", "id": base_id.raw(), "visible": false },
            { "type": "set_layer_opacity", "id": top.raw(), "opacity": 0.25 },
            { "type": "rename_layer", "id": top.raw(), "name": "Paint" }
        ],
        "output": "edited.lascaux"
    });
    fs::write(
        scratch.path().join("workflow.json"),
        serde_json::to_string(&workflow).unwrap(),
    )
    .unwrap();
    let edited_run = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert_ok(&edited_run);
    assert!(edited_run.stdout.is_empty());

    let mut second = Session::new(open_saved(&scratch.path().join("art.lascaux")));
    second
        .execute(Edit::SetLayerVisibility {
            id: base_id,
            visible: false,
        })
        .unwrap();
    second
        .execute(Edit::SetLayerOpacity {
            id: top,
            opacity: 0.25,
        })
        .unwrap();
    second
        .execute(Edit::RenameLayer {
            id: top,
            name: "Paint".to_string(),
        })
        .unwrap();
    let edited = open_saved(&scratch.path().join("edited.lascaux"));
    assert_same_document(second.document(), &edited);
    for y in 0..opened.height() {
        for x in 0..opened.width() {
            assert_eq!(
                edited.pixel(base_id, x, y).unwrap(),
                opened.pixel(base_id, x, y).unwrap()
            );
        }
    }
    assert!(!edited.is_visible(base_id).unwrap());
    assert_eq!(edited.layer_name(top).unwrap(), "Paint");
    assert_eq!(edited.opacity(top).unwrap().value(), 0.25);
    assert_eq!(edited.pixel(top, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));

    let listed = lascaux(scratch.path(), &["layers", "edited.lascaux"]);
    assert_ok(&listed);
    assert!(listed.stderr.is_empty());
    let json: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let layers = json["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0]["id"].as_u64().unwrap(), base_id.raw());
    assert!(!layers[0]["visible"].as_bool().unwrap());
    assert_eq!(layers[0]["index"].as_u64().unwrap(), 0);
    assert_eq!(layers[1]["name"].as_str().unwrap(), "Paint");
    assert_eq!(layers[1]["opacity"].as_f64().unwrap(), 0.25);

    let exported = lascaux(
        scratch.path(),
        &[
            "resize",
            "edited.lascaux",
            "--width",
            "2",
            "--height",
            "2",
            "-o",
            "flat.png",
        ],
    );
    assert_ok(&exported);
    let mut flat = Session::new(open_saved(&scratch.path().join("edited.lascaux")));
    flat.execute(Edit::Resize {
        width: 2,
        height: 2,
    })
    .unwrap();
    assert_eq!(
        fs::read(scratch.path().join("flat.png")).unwrap(),
        png_bytes(flat.document()).unwrap()
    );
    let reimported =
        document_from_png(&fs::read(scratch.path().join("flat.png")).unwrap()).unwrap();
    assert_eq!(reimported.layer_ids().count(), 1);
    assert_eq!(
        open_saved(&scratch.path().join("edited.lascaux"))
            .layer_ids()
            .count(),
        2
    );
}

#[test]
fn output_format_follows_the_flag_or_the_extension() {
    let scratch = Scratch::new("format");
    let source = write_sample(scratch.path());
    let by_flag = lascaux(
        scratch.path(),
        &[
            "blur", "in.png", "--radius", "1", "--format", "lascaux", "-o", "work.bin",
        ],
    );
    assert_ok(&by_flag);
    let mut session = Session::new(document_from_png(&source).unwrap());
    session.execute(Edit::GaussianBlur { radius: 1.0 }).unwrap();
    assert_same_document(
        session.document(),
        &document_from_project(&fs::read(scratch.path().join("work.bin")).unwrap()).unwrap(),
    );

    fs::rename(
        scratch.path().join("work.bin"),
        scratch.path().join("work.lascaux"),
    )
    .unwrap();
    let by_extension = lascaux(
        scratch.path(),
        &[
            "rotate",
            "work.lascaux",
            "--degrees",
            "90",
            "-o",
            "turned.lascaux",
        ],
    );
    assert_ok(&by_extension);
    session.execute(Edit::Rotate { degrees: 90.0 }).unwrap();
    assert_same_document(
        session.document(),
        &open_saved(&scratch.path().join("turned.lascaux")),
    );

    let png_flag = lascaux(
        scratch.path(),
        &[
            "rotate",
            "turned.lascaux",
            "--degrees",
            "90",
            "--format",
            "png",
            "-o",
            "flat.bin",
        ],
    );
    assert_ok(&png_flag);
    session.execute(Edit::Rotate { degrees: 90.0 }).unwrap();
    assert_eq!(
        fs::read(scratch.path().join("flat.bin")).unwrap(),
        png_bytes(session.document()).unwrap()
    );

    let clash = lascaux(
        scratch.path(),
        &[
            "resize",
            "in.png",
            "--width",
            "1",
            "--height",
            "1",
            "--format",
            "png",
            "-o",
            "clash.lascaux",
        ],
    );
    assert!(!clash.status.success());
    assert!(clash.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&clash.stderr).trim_end(),
        "output extension does not match --format"
    );
    assert!(!scratch.path().join("clash.lascaux").exists());

    let missing = lascaux(
        scratch.path(),
        &[
            "resize", "in.png", "--width", "1", "--height", "1", "-o", "bare",
        ],
    );
    assert!(!missing.status.success());
    assert_eq!(
        String::from_utf8_lossy(&missing.stderr).trim_end(),
        "output needs a .png or .lascaux extension, or --format"
    );
    assert!(!scratch.path().join("bare").exists());
}

#[test]
fn malformed_project_leaves_the_output_unwritten() {
    let scratch = Scratch::new("bad-project");
    fs::write(scratch.path().join("bad.lascaux"), b"not a project").unwrap();
    let listed = lascaux(scratch.path(), &["layers", "bad.lascaux"]);
    assert!(!listed.status.success());
    assert!(listed.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&listed.stderr).trim_end(),
        "malformed project"
    );
    let resize = lascaux(
        scratch.path(),
        &[
            "resize",
            "bad.lascaux",
            "--width",
            "1",
            "--height",
            "1",
            "-o",
            "out.png",
        ],
    );
    assert!(!resize.status.success());
    assert_eq!(
        String::from_utf8_lossy(&resize.stderr).trim_end(),
        "malformed project"
    );
    assert!(!scratch.path().join("out.png").exists());

    fs::write(scratch.path().join("notes.txt"), b"hello").unwrap();
    let unknown = lascaux(scratch.path(), &["layers", "notes.txt"]);
    assert!(!unknown.status.success());
    assert_eq!(
        String::from_utf8_lossy(&unknown.stderr).trim_end(),
        "notes.txt needs a .png or .lascaux extension"
    );
}

fn stamp() -> Rgba {
    Rgba {
        r: 9,
        g: 8,
        b: 7,
        a: 0,
    }
}

fn write_stack(dir: &Path) -> Document {
    let mut document = Document::new(2, 1).unwrap();
    let bottom = document.layer_ids().next().unwrap();
    document
        .set_pixel(
            bottom,
            0,
            0,
            Rgba {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
        )
        .unwrap();
    let top = document.add_layer();
    document
        .set_pixel(
            top,
            1,
            0,
            Rgba {
                r: 4,
                g: 5,
                b: 6,
                a: 255,
            },
        )
        .unwrap();
    fs::write(dir.join("in.lascaux"), project_bytes(&document).unwrap()).unwrap();
    document
}

fn write_stamp(dir: &Path) {
    // 1x1 RGBA pixel 9, 8, 7, 0. A flattened export drops color under alpha 0.
    let png = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 224, 228, 96, 103, 0,
        0, 0, 79, 0, 25, 211, 140, 179, 204, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    fs::write(dir.join("stamp.png"), png).unwrap();
}

#[test]
fn import_layer_round_trips_through_a_project_a_second_invocation_can_read() {
    let scratch = Scratch::new("import-layer");
    let source = write_stack(scratch.path());
    write_stamp(scratch.path());
    let bottom = source.layer_ids().next().unwrap();
    let top = source.layer_ids().last().unwrap();
    let imported = lascaux(
        scratch.path(),
        &[
            "import-layer",
            "in.lascaux",
            "--image",
            "stamp.png",
            "--x",
            "0",
            "--y",
            "0",
            "-o",
            "out.lascaux",
        ],
    );
    assert_ok(&imported);
    let opened = open_saved(&scratch.path().join("out.lascaux"));
    let ids: Vec<_> = opened.layer_ids().collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], bottom);
    assert_eq!(ids[1], top);
    let added = ids[2];
    assert_eq!(opened.layer_name(added).unwrap(), "stamp");
    assert_eq!(opened.pixel(added, 0, 0).unwrap(), Some(stamp()));
    assert_eq!(opened.pixel(added, 1, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(
        opened.pixel(bottom, 0, 0).unwrap(),
        source.pixel(bottom, 0, 0).unwrap()
    );
    assert_eq!(
        opened.pixel(top, 1, 0).unwrap(),
        source.pixel(top, 1, 0).unwrap()
    );

    let listed = lascaux(scratch.path(), &["layers", "out.lascaux"]);
    assert_ok(&listed);
    let json: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let layers = json["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 3);
    assert_eq!(layers[2]["name"], "stamp");
    assert_eq!(layers[2]["index"], 2);
}

#[test]
fn import_layer_above_the_bottom_layer_sits_between_them() {
    let scratch = Scratch::new("import-above");
    let source = write_stack(scratch.path());
    write_stamp(scratch.path());
    let bottom = source.layer_ids().next().unwrap();
    let top = source.layer_ids().last().unwrap();
    let above = bottom.raw().to_string();
    let imported = lascaux(
        scratch.path(),
        &[
            "import-layer",
            "in.lascaux",
            "--image",
            "stamp.png",
            "--x",
            "1",
            "--y",
            "0",
            "--above",
            &above,
            "-o",
            "out.lascaux",
        ],
    );
    assert_ok(&imported);
    let opened = open_saved(&scratch.path().join("out.lascaux"));
    let ids: Vec<_> = opened.layer_ids().collect();
    assert_eq!(ids[0], bottom);
    assert_eq!(ids[2], top);
    let added = ids[1];
    assert_eq!(opened.pixel(added, 1, 0).unwrap(), Some(stamp()));
    assert_eq!(opened.pixel(added, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(
        opened.pixel(bottom, 0, 0).unwrap(),
        source.pixel(bottom, 0, 0).unwrap()
    );
}

#[test]
fn a_workflow_insert_raster_layer_writes_the_same_pixels() {
    let scratch = Scratch::new("import-workflow");
    let source = write_stack(scratch.path());
    let bottom = source.layer_ids().next().unwrap();
    let workflow = serde_json::json!({
        "input": "in.lascaux",
        "commands": [{
            "type": "insert_raster_layer",
            "above": bottom.raw(),
            "x": 0,
            "y": 0,
            "width": 1,
            "height": 1,
            "pixels": [[9, 8, 7, 0]],
            "name": "Dot"
        }],
        "output": "out.lascaux"
    });
    fs::write(
        scratch.path().join("workflow.json"),
        serde_json::to_string(&workflow).unwrap(),
    )
    .unwrap();
    let ran = lascaux(scratch.path(), &["run", "workflow.json"]);
    assert_ok(&ran);
    let opened = open_saved(&scratch.path().join("out.lascaux"));
    let added = opened.layer_ids().nth(1).unwrap();
    assert_eq!(opened.layer_name(added).unwrap(), "Dot");
    assert_eq!(opened.pixel(added, 0, 0).unwrap(), Some(stamp()));
    assert_eq!(
        opened.pixel(bottom, 0, 0).unwrap(),
        source.pixel(bottom, 0, 0).unwrap()
    );
}

#[test]
fn import_layer_accepts_a_negative_origin() {
    let scratch = Scratch::new("import-negative");
    let source = write_stack(scratch.path());
    let mut image = Document::new(2, 2).unwrap();
    let id = image.layer_ids().next().unwrap();
    image
        .set_pixel(
            id,
            0,
            0,
            Rgba {
                r: 1,
                g: 0,
                b: 0,
                a: 255,
            },
        )
        .unwrap();
    let kept = Rgba {
        r: 9,
        g: 8,
        b: 7,
        a: 255,
    };
    image.set_pixel(id, 1, 1, kept).unwrap();
    fs::write(scratch.path().join("wide.png"), png_bytes(&image).unwrap()).unwrap();
    let imported = lascaux(
        scratch.path(),
        &[
            "import-layer",
            "in.lascaux",
            "--image",
            "wide.png",
            "--x",
            "-1",
            "--y",
            "-1",
            "-o",
            "out.lascaux",
        ],
    );
    assert_ok(&imported);
    let opened = open_saved(&scratch.path().join("out.lascaux"));
    let added = opened.layer_ids().last().unwrap();
    let bottom = source.layer_ids().next().unwrap();
    assert_eq!(opened.pixel(added, 0, 0).unwrap(), Some(kept));
    assert_eq!(opened.pixel(added, 1, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(
        opened.pixel(bottom, 0, 0).unwrap(),
        source.pixel(bottom, 0, 0).unwrap()
    );
}

#[test]
fn import_layer_failures_leave_the_output_absent() {
    let scratch = Scratch::new("import-fail");
    write_stack(scratch.path());
    write_stamp(scratch.path());
    let outside = lascaux(
        scratch.path(),
        &[
            "import-layer",
            "in.lascaux",
            "--image",
            "stamp.png",
            "--x",
            "10",
            "--y",
            "0",
            "-o",
            "out.lascaux",
        ],
    );
    assert!(!outside.status.success());
    assert_eq!(
        String::from_utf8_lossy(&outside.stderr).trim_end(),
        "raster does not intersect the canvas"
    );
    assert!(!scratch.path().join("out.lascaux").exists());

    fs::write(scratch.path().join("bad.png"), b"not a png").unwrap();
    let malformed = lascaux(
        scratch.path(),
        &[
            "import-layer",
            "in.lascaux",
            "--image",
            "bad.png",
            "--x",
            "0",
            "--y",
            "0",
            "-o",
            "bad-out.lascaux",
        ],
    );
    assert!(!malformed.status.success());
    assert_eq!(
        String::from_utf8_lossy(&malformed.stderr).trim_end(),
        "png bytes are malformed"
    );
    assert!(!scratch.path().join("bad-out.lascaux").exists());
}

#[test]
fn generate_without_a_key_writes_nothing() {
    let scratch = Scratch::new("generate-no-key");
    write_sample(scratch.path());
    let output = Command::new(env!("CARGO_BIN_EXE_lascaux-cli"))
        .current_dir(scratch.path())
        .args([
            "generate",
            "in.png",
            "--prompt",
            "a red circle",
            "-o",
            "out.lascaux",
        ])
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("OPENAI_API_KEY is not set"), "{stderr}");
    assert!(!stderr.contains("sk-"), "{stderr}");
    assert!(!scratch.path().join("out.lascaux").exists());
}

#[test]
fn providers_lists_models_and_unknown_names_write_nothing() {
    let scratch = Scratch::new("providers");
    write_sample(scratch.path());
    let listed = Command::new(env!("CARGO_BIN_EXE_lascaux-cli"))
        .current_dir(scratch.path())
        .args(["providers"])
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(stdout.contains("openai"), "{stdout}");
    assert!(stdout.contains("OpenAI"), "{stdout}");
    assert!(stdout.contains("gpt-image-2.5-flare"), "{stdout}");
    assert!(stdout.contains("text-to-image"), "{stdout}");
    assert!(stdout.contains("image-to-image"), "{stdout}");
    assert!(stdout.contains("references 1"), "{stdout}");
    assert!(stdout.contains("OPENAI_API_KEY is not set"), "{stdout}");
    assert!(stdout.contains("gemini Gemini"), "{stdout}");
    assert!(stdout.contains("gemini-nano-banana-3"), "{stdout}");
    assert!(stdout.contains("Nano Banana 3"), "{stdout}");
    assert!(stdout.contains("gemini-nano-banana-2.1"), "{stdout}");
    assert!(stdout.contains("gemini-3-pro-image"), "{stdout}");
    assert!(stdout.contains("GEMINI_API_KEY is not set"), "{stdout}");
    assert!(!stdout.contains("sk-"), "{stdout}");

    let unknown_provider = Command::new(env!("CARGO_BIN_EXE_lascaux-cli"))
        .current_dir(scratch.path())
        .args([
            "generate",
            "in.png",
            "--prompt",
            "a red circle",
            "--provider",
            "missing",
            "-o",
            "out.lascaux",
        ])
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .output()
        .unwrap();
    assert!(!unknown_provider.status.success());
    let stderr = String::from_utf8_lossy(&unknown_provider.stderr);
    assert!(stderr.contains("unknown provider missing"), "{stderr}");
    assert!(!scratch.path().join("out.lascaux").exists());

    let unknown_model = Command::new(env!("CARGO_BIN_EXE_lascaux-cli"))
        .current_dir(scratch.path())
        .args([
            "generate",
            "in.png",
            "--prompt",
            "a red circle",
            "--model",
            "missing",
            "-o",
            "out.lascaux",
        ])
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .output()
        .unwrap();
    assert!(!unknown_model.status.success());
    let stderr = String::from_utf8_lossy(&unknown_model.stderr);
    assert!(stderr.contains("unknown model missing"), "{stderr}");
    assert!(!stderr.contains("OPENAI_API_KEY"), "{stderr}");
    assert!(!scratch.path().join("out.lascaux").exists());

    let gemini = Command::new(env!("CARGO_BIN_EXE_lascaux-cli"))
        .current_dir(scratch.path())
        .args([
            "generate",
            "in.png",
            "--prompt",
            "a red circle",
            "--provider",
            "gemini",
            "--model",
            "gemini-nano-banana-2.1",
            "-o",
            "out.lascaux",
        ])
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .output()
        .unwrap();
    assert!(!gemini.status.success());
    let stderr = String::from_utf8_lossy(&gemini.stderr);
    assert!(stderr.contains("GEMINI_API_KEY is not set"), "{stderr}");
    assert!(!stderr.contains("OPENAI_API_KEY"), "{stderr}");
    assert!(!scratch.path().join("out.lascaux").exists());
}
