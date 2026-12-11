//! Opens a PNG, runs session commands, and writes a PNG.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use lascaux_engine::{
    Command, Document, EngineError, PngError, Session, command_from_json, document_from_png,
    png_bytes,
};
use serde_json::{Map, Value, json};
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
    Engine(#[from] EngineError),
    #[error("invalid workflow json: {0}")]
    Workflow(String),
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
        #[arg(short, long)]
        output: PathBuf,
    },
    Rotate {
        input: PathBuf,
        #[arg(long)]
        degrees: f32,
        #[arg(short, long)]
        output: PathBuf,
    },
    Blur {
        input: PathBuf,
        #[arg(long)]
        radius: f32,
        #[arg(short, long)]
        output: PathBuf,
    },
    Execute {
        input: PathBuf,
        #[arg(long)]
        command: String,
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
}

struct Workflow {
    input: PathBuf,
    commands: Vec<Command>,
    output: PathBuf,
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
            output,
        } => edit_png(&input, vec![Command::Resize { width, height }], &output),
        CliCommand::Rotate {
            input,
            degrees,
            output,
        } => edit_png(&input, vec![Command::Rotate { degrees }], &output),
        CliCommand::Blur {
            input,
            radius,
            output,
        } => edit_png(&input, vec![Command::GaussianBlur { radius }], &output),
        CliCommand::Execute {
            input,
            command,
            output,
        } => {
            let command = command_from_json(&command)?;
            edit_png(&input, vec![command], &output)
        }
        CliCommand::Run { workflow } => run_workflow(&workflow),
        CliCommand::Layers { input, command } => list_layers(&input, command),
    }
}

fn run_workflow(path: &Path) -> Result<(), CliError> {
    let text = fs::read_to_string(path).map_err(|source| CliError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let workflow = parse_workflow(&text)?;
    edit_png(&workflow.input, workflow.commands, &workflow.output)
}

fn parse_workflow(text: &str) -> Result<Workflow, CliError> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| CliError::Workflow(error.to_string()))?;
    let Some(fields) = value.as_object() else {
        return Err(CliError::Workflow(
            "workflow json must be an object".to_string(),
        ));
    };
    let allowed = ["input", "commands", "output"];
    if fields.len() != allowed.len() || allowed.iter().any(|key| !fields.contains_key(*key)) {
        return Err(CliError::Workflow(
            "workflow json has unknown or missing fields".to_string(),
        ));
    }
    let input = PathBuf::from(required_str(fields, "input")?);
    let output = PathBuf::from(required_str(fields, "output")?);
    let Some(listed) = fields.get("commands").and_then(Value::as_array) else {
        return Err(CliError::Workflow("commands must be an array".to_string()));
    };
    let mut commands = Vec::with_capacity(listed.len());
    for command in listed {
        commands.push(command_from_json(&command.to_string())?);
    }
    Ok(Workflow {
        input,
        commands,
        output,
    })
}

fn required_str<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<&'a str, CliError> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::Workflow(format!("{key} must be a string")))
}

fn list_layers(input: &Path, commands: Vec<String>) -> Result<(), CliError> {
    let mut parsed = Vec::with_capacity(commands.len());
    for command in commands {
        parsed.push(command_from_json(&command)?);
    }
    let bytes = fs::read(input).map_err(|source| CliError::Read {
        path: input.to_path_buf(),
        source,
    })?;
    let mut session = Session::new(document_from_png(&bytes)?);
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

fn edit_png(input: &Path, commands: Vec<Command>, output: &Path) -> Result<(), CliError> {
    let bytes = fs::read(input).map_err(|source| CliError::Read {
        path: input.to_path_buf(),
        source,
    })?;
    let mut session = Session::new(document_from_png(&bytes)?);
    for command in commands {
        session.execute(command)?;
    }
    let encoded = png_bytes(session.document())?;
    fs::write(output, encoded).map_err(|source| CliError::Write {
        path: output.to_path_buf(),
        source,
    })
}
