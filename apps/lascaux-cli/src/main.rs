use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::{Parser, Subcommand, ValueEnum};
use lascaux_engine::{
    Command, Document, EngineError, LayerId, PngError, ProjectError, Session, command_from_json,
    document_from_png, document_from_project, png_bytes, project_bytes, raster_from_png,
};
use lascaux_generate::{
    GenerationRequest, ProviderError, ProviderRegistry, generate_with, layer_name_from_prompt,
    plan_raster,
};
use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer};
use serde_json::{json, value::RawValue};
use thiserror::Error;

#[derive(Debug, Error)]
enum CliError {
    #[error("failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Png(#[from] PngError),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error("invalid workflow json: {0}")]
    Workflow(String),
    #[error("{0}")]
    Format(String),
    #[error("{0}")]
    Generate(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ImageFormat {
    Png,
    Lascaux,
}

#[derive(Parser)]
#[command(name = "lascaux-cli")]
struct Cli {
    #[command(subcommand)]
    command: CliCommand,
}

#[derive(Subcommand)]
enum CliCommand {
    Resize {
        input: PathBuf,
        #[arg(long)]
        width: u32,
        #[arg(long)]
        height: u32,
        #[arg(long, value_enum)]
        format: Option<ImageFormat>,
        #[arg(short, long)]
        output: PathBuf,
    },
    Rotate {
        input: PathBuf,
        #[arg(long)]
        degrees: f32,
        #[arg(long, value_enum)]
        format: Option<ImageFormat>,
        #[arg(short, long)]
        output: PathBuf,
    },
    Blur {
        input: PathBuf,
        #[arg(long)]
        radius: f32,
        #[arg(long, value_enum)]
        format: Option<ImageFormat>,
        #[arg(short, long)]
        output: PathBuf,
    },
    Execute {
        input: PathBuf,
        #[arg(long)]
        command: String,
        #[arg(long, value_enum)]
        format: Option<ImageFormat>,
        #[arg(short, long)]
        output: PathBuf,
    },
    Run {
        workflow: PathBuf,
    },
    Layers {
        input: PathBuf,
        #[arg(long)]
        command: Vec<String>,
    },
    ImportLayer {
        input: PathBuf,
        #[arg(long)]
        image: PathBuf,
        #[arg(long, allow_negative_numbers = true)]
        x: i32,
        #[arg(long, allow_negative_numbers = true)]
        y: i32,
        #[arg(long)]
        above: Option<u64>,
        #[arg(long, value_enum)]
        format: Option<ImageFormat>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Generates an image and inserts it as one layer above the top layer.
    Generate {
        input: PathBuf,
        #[arg(long)]
        prompt: String,
        /// Sends the flattened input image with the prompt.
        #[arg(long)]
        reference: bool,
        /// Provider id. Defaults to the first built-in provider.
        #[arg(long)]
        provider: Option<String>,
        /// Model id for `--provider`. Defaults to that provider's first model.
        #[arg(long)]
        model: Option<String>,
        #[arg(long, value_enum)]
        format: Option<ImageFormat>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Lists built-in image providers and their models.
    Providers,
}

/// One workflow file: an input, the commands to run in order, and an output.
///
/// Unknown fields fail, and every field is required. Each command parses
/// with the same strict rules as `execute --command`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Workflow {
    input: PathBuf,
    commands: Vec<Box<RawValue>>,
    output: PathBuf,
}

/// Reads a workflow only from a JSON object.
///
/// The derived `Workflow` deserializer would also accept a positional array
/// such as `["in.png", [], "out.png"]`. This gate rejects that shape before
/// any field is read, so the object-only wire format stays the only contract.
struct WorkflowObject;

impl<'de> Visitor<'de> for WorkflowObject {
    type Value = Workflow;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a workflow object")
    }

    fn visit_map<A>(self, map: A) -> Result<Workflow, A::Error>
    where
        A: MapAccess<'de>,
    {
        Workflow::deserialize(MapAccessDeserializer::new(map))
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), CliError> {
    match Cli::parse().command {
        CliCommand::Resize {
            input,
            width,
            height,
            format,
            output,
        } => edit(
            &input,
            vec![Command::Resize { width, height }],
            &output,
            format,
        ),
        CliCommand::Rotate {
            input,
            degrees,
            format,
            output,
        } => edit(&input, vec![Command::Rotate { degrees }], &output, format),
        CliCommand::Blur {
            input,
            radius,
            format,
            output,
        } => edit(
            &input,
            vec![Command::GaussianBlur { radius }],
            &output,
            format,
        ),
        CliCommand::Execute {
            input,
            command,
            format,
            output,
        } => {
            let command = command_from_json(&command)?;
            edit(&input, vec![command], &output, format)
        }
        CliCommand::Run { workflow } => run_workflow(&workflow),
        CliCommand::Layers { input, command } => list_layers(&input, command),
        CliCommand::ImportLayer {
            input,
            image,
            x,
            y,
            above,
            format,
            output,
        } => import_layer(&input, &image, x, y, above, &output, format),
        CliCommand::Generate {
            input,
            prompt,
            reference,
            provider,
            model,
            format,
            output,
        } => {
            let registry = ProviderRegistry::builtin();
            generate_file(
                &input,
                &prompt,
                reference,
                &output,
                format,
                &ProviderChoice {
                    registry: &registry,
                    provider: provider.as_deref(),
                    model: model.as_deref(),
                },
                &AtomicBool::new(false),
            )
        }
        CliCommand::Providers => {
            println!("{}", ProviderRegistry::builtin().describe());
            Ok(())
        }
    }
}

fn import_layer(
    input: &Path,
    image: &Path,
    x: i32,
    y: i32,
    above: Option<u64>,
    output: &Path,
    format: Option<ImageFormat>,
) -> Result<(), CliError> {
    let format = output_format(output, format)?;
    let bytes = fs::read(image).map_err(|source| CliError::Read {
        path: image.to_path_buf(),
        source,
    })?;
    let (width, height, pixels) = raster_from_png(&bytes)?;
    let name = layer_name_from_image(image)?;
    let document = open_document(input)?;
    let above = match above {
        Some(raw) => LayerId::from_raw(raw),
        None => document.layer_ids().last().expect("a document has a layer"),
    };
    let pixels = pixels
        .into_iter()
        .map(|pixel| [pixel.r, pixel.g, pixel.b, pixel.a])
        .collect();
    let mut session = Session::new(document);
    session.execute(Command::InsertRasterLayer {
        above,
        x,
        y,
        width,
        height,
        pixels,
        name,
        opacity: 1.0,
    })?;
    write_document(output, format, session.document())
}

struct ProviderChoice<'a> {
    registry: &'a ProviderRegistry,
    provider: Option<&'a str>,
    model: Option<&'a str>,
}

fn generate_file(
    input: &Path,
    prompt: &str,
    reference: bool,
    output: &Path,
    format: Option<ImageFormat>,
    choice: &ProviderChoice<'_>,
    cancel: &AtomicBool,
) -> Result<(), CliError> {
    let format = output_format(output, format)?;
    let document = open_document(input)?;
    let document = generate_into(document, prompt, reference, choice, cancel)?;
    write_document(output, format, &document)
}

fn generate_into(
    document: Document,
    prompt: &str,
    reference: bool,
    choice: &ProviderChoice<'_>,
    cancel: &AtomicBool,
) -> Result<Document, CliError> {
    layer_name_from_prompt(prompt).map_err(|error| CliError::Generate(error.to_string()))?;
    let above = document.layer_ids().last().expect("a document has a layer");
    let reference_png = if reference {
        Some(png_bytes(&document)?)
    } else {
        None
    };
    let request = GenerationRequest {
        prompt: prompt.to_string(),
        reference_png,
        width: document.width(),
        height: document.height(),
    };
    let png = generate_with(
        choice.registry,
        choice.provider,
        choice.model,
        &request,
        cancel,
    )
    .map_err(|error| CliError::Generate(error.to_string()))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CliError::Generate(ProviderError::Cancelled.to_string()));
    }
    let planned = plan_raster(prompt, &png, document.width(), document.height())
        .map_err(|error| CliError::Generate(error.to_string()))?;
    let mut session = Session::new(document);
    session.execute(Command::InsertRasterLayer {
        above,
        x: planned.x,
        y: planned.y,
        width: planned.width,
        height: planned.height,
        pixels: planned.pixels,
        name: planned.name,
        opacity: 1.0,
    })?;
    Ok(session.document().clone())
}

fn layer_name_from_image(path: &Path) -> Result<String, CliError> {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let name = strip_png_suffix(stem);
    if name.is_empty() {
        return Err(CliError::Format(
            "image file name has no layer name".to_string(),
        ));
    }
    Ok(name.to_string())
}

fn strip_png_suffix(stem: &str) -> &str {
    let Some(bare) = stem.len().checked_sub(4) else {
        return stem;
    };
    if stem.as_bytes()[bare..].eq_ignore_ascii_case(b".png") {
        &stem[..bare]
    } else {
        stem
    }
}

fn run_workflow(path: &Path) -> Result<(), CliError> {
    let text = fs::read_to_string(path).map_err(|source| CliError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let workflow = parse_workflow(&text)?;
    let commands = workflow
        .commands
        .into_iter()
        .map(|raw| command_from_json(raw.get()))
        .collect::<Result<Vec<Command>, EngineError>>()?;
    edit(&workflow.input, commands, &workflow.output, None)
}

fn parse_workflow(text: &str) -> Result<Workflow, CliError> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let workflow = deserializer
        .deserialize_map(WorkflowObject)
        .map_err(|error| CliError::Workflow(error.to_string()))?;
    // `deserialize_map` stops at the object's closing brace, so anything after
    // it would be silently ignored. `end` requires the input to be exhausted --
    // trailing whitespace is fine, but trailing garbage or a second concatenated
    // object is rejected.
    deserializer
        .end()
        .map_err(|error| CliError::Workflow(error.to_string()))?;
    Ok(workflow)
}

fn list_layers(input: &Path, commands: Vec<String>) -> Result<(), CliError> {
    let mut parsed = Vec::with_capacity(commands.len());
    for command in commands {
        parsed.push(command_from_json(&command)?);
    }
    let mut session = Session::new(open_document(input)?);
    for command in parsed {
        session.execute(command)?;
    }
    println!("{}", layer_listing(session.document())?);
    Ok(())
}

fn layer_listing(document: &Document) -> Result<String, CliError> {
    let mut layers = Vec::new();
    for (index, id) in document.layer_ids().enumerate() {
        layers.push(json!({
            "id": id.raw(),
            "name": document.layer_name(id).map_err(EngineError::from)?,
            "visible": document.is_visible(id).map_err(EngineError::from)?,
            "opacity": document.opacity(id).map_err(EngineError::from)?.value(),
            "index": index,
        }));
    }
    Ok(serde_json::to_string(&json!({ "layers": layers })).expect("layer listing is json"))
}

fn edit(
    input: &Path,
    commands: Vec<Command>,
    output: &Path,
    format: Option<ImageFormat>,
) -> Result<(), CliError> {
    let format = output_format(output, format)?;
    let mut session = Session::new(open_document(input)?);
    for command in commands {
        session.execute(command)?;
    }
    write_document(output, format, session.document())
}

fn extension_format(path: &Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("png") {
        Some(ImageFormat::Png)
    } else if ext.eq_ignore_ascii_case("lascaux") {
        Some(ImageFormat::Lascaux)
    } else {
        None
    }
}

fn output_format(path: &Path, explicit: Option<ImageFormat>) -> Result<ImageFormat, CliError> {
    let from_path = extension_format(path);
    match (explicit, from_path) {
        (Some(flag), Some(ext)) if flag != ext => Err(CliError::Format(
            "output extension does not match --format".to_string(),
        )),
        (Some(flag), _) => Ok(flag),
        (None, Some(ext)) => Ok(ext),
        (None, None) => Err(CliError::Format(
            "output needs a .png or .lascaux extension, or --format".to_string(),
        )),
    }
}

fn open_document(path: &Path) -> Result<Document, CliError> {
    let bytes = fs::read(path).map_err(|source| CliError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    match extension_format(path) {
        Some(ImageFormat::Png) => Ok(document_from_png(&bytes)?),
        Some(ImageFormat::Lascaux) => Ok(document_from_project(&bytes)?),
        None => Err(CliError::Format(format!(
            "{} needs a .png or .lascaux extension",
            path.display()
        ))),
    }
}

fn write_document(path: &Path, format: ImageFormat, document: &Document) -> Result<(), CliError> {
    let encoded = match format {
        ImageFormat::Png => png_bytes(document)?,
        ImageFormat::Lascaux => project_bytes(document)?,
    };
    fs::write(path, encoded).map_err(|source| CliError::Write {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use lascaux_engine::{Document, Rgba, document_from_project, png_bytes, project_bytes};
    use std::sync::Arc;

    use lascaux_generate::{ImageProvider, ProviderError, ProviderRegistry, ScriptedProvider};

    use super::*;

    fn canvas() -> Document {
        let mut document = Document::new(4, 2).unwrap();
        let id = document.layer_ids().next().unwrap();
        document
            .set_pixel(
                id,
                0,
                0,
                Rgba {
                    r: 10,
                    g: 20,
                    b: 30,
                    a: 255,
                },
            )
            .unwrap();
        document
    }

    fn dot(pixel: Rgba) -> Vec<u8> {
        let mut document = Document::new(1, 1).unwrap();
        let id = document.layer_ids().next().unwrap();
        document.set_pixel(id, 0, 0, pixel).unwrap();
        png_bytes(&document).unwrap()
    }

    #[test]
    fn generate_inserts_a_layer_and_keeps_it_in_the_project() {
        let color = Rgba {
            r: 9,
            g: 8,
            b: 7,
            a: 255,
        };
        let provider = Arc::new(ScriptedProvider::new(Ok(dot(color))));
        let registry = registry_of(&provider);
        let source = canvas();
        let before = source.layer_ids().count();
        let document = generate_into(
            source,
            "  red   circle ",
            false,
            &chosen(&registry),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(document.layer_ids().count(), before + 1);
        let id = document.layer_ids().last().unwrap();
        assert_eq!(document.layer_name(id).unwrap(), "red circle");
        assert_eq!(document.pixel(id, 0, 0).unwrap(), Some(color));
        assert_eq!(document.pixel(id, 1, 0).unwrap(), Some(color));
        assert_eq!(provider.calls()[0].model, "scripted");
        assert_eq!(
            (
                provider.calls()[0].request.width,
                provider.calls()[0].request.height
            ),
            (4, 2)
        );
        assert!(provider.calls()[0].request.reference_png.is_none());
        let opened = document_from_project(&project_bytes(&document).unwrap()).unwrap();
        let opened_id = opened.layer_ids().last().unwrap();
        assert_eq!(opened.pixel(opened_id, 0, 0).unwrap(), Some(color));

        let again = Arc::new(ScriptedProvider::new(Ok(dot(Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        }))));
        let again_registry = registry_of(&again);
        let twice = generate_into(
            document,
            "second",
            false,
            &chosen(&again_registry),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(twice.layer_ids().count(), before + 2);
        assert_eq!(twice.pixel(id, 0, 0).unwrap(), Some(color));
    }

    #[test]
    fn generate_sends_the_flattened_input_when_asked() {
        let source = canvas();
        let flat = png_bytes(&source).unwrap();
        let provider = Arc::new(ScriptedProvider::new(Ok(dot(Rgba {
            r: 1,
            g: 0,
            b: 0,
            a: 255,
        }))));
        let registry = registry_of(&provider);
        generate_into(
            source,
            "from this",
            true,
            &chosen(&registry),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            provider.calls()[0].request.reference_png.as_deref(),
            Some(flat.as_slice())
        );
    }

    #[test]
    fn a_failed_generation_does_not_write_a_file() {
        let dir = std::env::temp_dir().join(format!("lascaux-generate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.png");
        fs::write(&input, png_bytes(&canvas()).unwrap()).unwrap();
        let output = dir.join("out.lascaux");
        let provider = Arc::new(ScriptedProvider::new(Err(ProviderError::Failed(
            "the image service rejected the request".to_string(),
        ))));
        let registry = registry_of(&provider);
        let error = generate_file(
            &input,
            "a circle",
            false,
            &output,
            None,
            &chosen(&registry),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.to_string().contains("rejected"));
        assert!(!output.exists());

        let cancelled = Arc::new(ScriptedProvider::new(Ok(dot(Rgba::TRANSPARENT))));
        let cancelled_registry = registry_of(&cancelled);
        let error = generate_into(
            canvas(),
            "   ",
            false,
            &chosen(&cancelled_registry),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.to_string().contains("prompt"));
        assert!(cancelled.calls().is_empty());

        let malformed = Arc::new(ScriptedProvider::new(Ok(b"not a png".to_vec())));
        let malformed_registry = registry_of(&malformed);
        assert!(
            generate_into(
                canvas(),
                "a circle",
                false,
                &chosen(&malformed_registry),
                &AtomicBool::new(false),
            )
            .is_err()
        );
        let cancel = AtomicBool::new(true);
        let skipped = Arc::new(ScriptedProvider::new(Ok(dot(Rgba {
            r: 1,
            g: 1,
            b: 1,
            a: 255,
        }))));
        let skipped_registry = registry_of(&skipped);
        assert!(
            generate_into(
                canvas(),
                "a circle",
                false,
                &chosen(&skipped_registry),
                &cancel,
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn registry_of(provider: &Arc<ScriptedProvider>) -> ProviderRegistry {
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::clone(provider) as Arc<dyn ImageProvider>);
        registry
    }

    fn chosen(registry: &ProviderRegistry) -> ProviderChoice<'_> {
        ProviderChoice {
            registry,
            provider: None,
            model: None,
        }
    }
}
