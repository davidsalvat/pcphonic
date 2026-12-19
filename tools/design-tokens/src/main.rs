//! `design-tokens [--root <repo>] [--check]`: regenerate the files derived from `design/`, or
//! with `--check` only verify them (exit 1 and the stale paths on stderr).

use std::{path::PathBuf, process::ExitCode};

use anyhow::{Context, Result, bail};
use design_tokens::{generate, model::Design, stale, write};

fn run() -> Result<ExitCode> {
    let mut check = false;
    let mut root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--root" => {
                root = args
                    .next()
                    .map(PathBuf::from)
                    .context("--root needs a path")?
            }
            other => bail!("unknown argument {other:?} (use --check, --root <dir>)"),
        }
    }

    let design = Design::load(&root)?;
    let outputs = generate(&design);
    if check {
        let stale = stale(&root, &outputs);
        if stale.is_empty() {
            return Ok(ExitCode::SUCCESS);
        }
        for path in &stale {
            eprintln!("stale: {}", path.display());
        }
        eprintln!("run `cargo run -p design-tokens` to regenerate");
        return Ok(ExitCode::from(1));
    }
    write(&root, &outputs)?;
    println!("wrote {} files", outputs.len());
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
