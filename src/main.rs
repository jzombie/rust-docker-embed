//! `docker-embed` command line interface.
//!
//! currently offers one subcommand:
//!
//! - `clean`: remove the `.docker-embed` scratch exports,
//!   `container-artifacts` staging trees, and `target` build
//!   output a build leaves behind, optionally along with the
//!   Docker images the builds tagged.

use clap::{Args, Parser, Subcommand};
use docker_embed::clean::{CleanOptions, clean};
use docker_embed_extras::clap;
use std::path::PathBuf;
use std::process::ExitCode;

/// Build a generic Dockerfile at compile time and embed its
/// exported artifact tree into a Rust binary, via OxDock.
///
/// This binary is the maintenance companion to the `docker_embed!`
/// macro: it cleans up the on-disk trees the macro leaves behind.
#[derive(Parser)]
#[command(version, about, long_about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Remove `.docker-embed`, `container-artifacts`, and `target` trees
    Clean(CleanArgs),
}

/// Arguments for `docker-embed clean`.
#[derive(Args)]
struct CleanArgs {
    /// Roots to search recursively (repeatable)
    ///
    /// Searches each path for `.docker-embed`,
    /// `container-artifacts`, and `target` directories. `.git/`
    /// subtrees are pruned, and symlinks are never followed.
    /// With no paths, the current directory is searched.
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// Also remove docker-embed build images
    ///
    /// Removes every image whose repository contains
    /// `-docker-embed-`, the shape of the default `tag`. Images
    /// with custom tags are left alone; remove those with
    /// `docker rmi`.
    #[arg(long)]
    images: bool,

    /// Report what would be removed without removing it
    #[arg(long)]
    dry_run: bool,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Clean(args) => run_clean(args),
    }
}

/// Run one `clean` sweep and print its outcome.
///
/// - Each removal is echoed as it happens (`removed`/`would
///   remove` plus the path or image reference).
/// - Failures go to stderr and flip the exit code to failure,
///   but never stop the rest of the sweep.
fn run_clean(args: CleanArgs) -> ExitCode {
    let options = CleanOptions {
        roots: args.paths,
        dry_run: args.dry_run,
        images: args.images,
    };
    let report = clean(&options);
    let verb = if options.dry_run {
        "would remove"
    } else {
        "removed"
    };
    for dir in &report.removed_dirs {
        println!("{verb} {}", dir.display());
    }
    for image in &report.removed_images {
        println!("{verb} docker image {image}");
    }
    if report.removed_dirs.is_empty() && report.removed_images.is_empty() {
        println!("nothing to clean");
    }
    for error in &report.errors {
        eprintln!("error: {error}");
    }
    if report.errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
