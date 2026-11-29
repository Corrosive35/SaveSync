//! Usage : cargo run --example scan -- [--download | --manifest m.yaml] [--files] [--config] [--steam dossier]

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use savesync_agent::detect::{
    Fetched, MANIFEST_ATTRIBUTION, MANIFEST_URL, Manifest, ManifestCache, ManifestFetcher, ScanOptions, scan,
};

struct Args {
    manifest: Option<PathBuf>,
    download: bool,
    files: bool,
    config: bool,
    steam: Vec<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        manifest: None,
        download: false,
        files: false,
        config: false,
        steam: Vec::new(),
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--manifest" => args.manifest = Some(iter.next().ok_or("--manifest <fichier.yaml>")?.into()),
            "--steam" => args.steam.push(iter.next().ok_or("--steam <dossier>")?.into()),
            "--download" => args.download = true,
            "--files" => args.files = true,
            "--config" => args.config = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("option inconnue : {other}")),
        }
    }
    Ok(args)
}

struct CurlFetcher;

impl ManifestFetcher for CurlFetcher {
    fn fetch(&self, url: &str, etag: Option<&str>) -> Result<Fetched, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let headers = dir.path().join("headers");
        let body = dir.path().join("body");
        let mut command = Command::new("curl");
        command
            .args(["-sS", "-L", "--fail", "--max-time", "120", "-D"])
            .arg(&headers)
            .arg("-o")
            .arg(&body);
        if let Some(etag) = etag {
            command.arg("-H").arg(format!("If-None-Match: {etag}"));
        }
        let status = command
            .arg(url)
            .status()
            .map_err(|e| format!("curl introuvable : {e}"))?;
        if !status.success() {
            return Err(format!("curl a échoué ({status})"));
        }
        let headers = std::fs::read_to_string(&headers).map_err(|e| e.to_string())?;
        // Avec -L, plusieurs réponses se suivent : seule la dernière compte.
        let last = headers.rsplit("HTTP/").next().unwrap_or_default();
        let code = last.split_whitespace().nth(1).unwrap_or_default();
        if code == "304" {
            return Ok(Fetched::NotModified);
        }
        let etag = last.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("etag")
                .then(|| value.trim().to_owned())
        });
        let body = std::fs::read(&body).map_err(|e| e.to_string())?;
        Ok(Fetched::Modified { body, etag })
    }
}

fn load_manifest(args: &Args, cache: &ManifestCache) -> Result<Option<Manifest>, String> {
    if let Some(path) = &args.manifest {
        let manifest = savesync_agent::detect::manifest_cache::load_yaml_file(path).map_err(|e| e.to_string())?;
        return Ok(Some(manifest));
    }
    if args.download {
        eprintln!("Mise à jour du manifeste ({MANIFEST_URL})…");
        match cache.update(&CurlFetcher, MANIFEST_URL) {
            Ok(outcome) => eprintln!("  {outcome:?}"),
            Err(error) => eprintln!("  échec : {error} (le cache existant, s'il y en a un, est gardé)"),
        }
    }
    cache.load().map_err(|e| e.to_string())
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["o", "Ko", "Mo", "Go"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} o")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            if !error.is_empty() {
                eprintln!("{error}");
            }
            eprintln!("usage : scan [--manifest fichier.yaml | --download] [--files] [--config] [--steam dossier]…");
            return ExitCode::from(2);
        }
    };
    let mut options = match ScanOptions::current() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let cache = ManifestCache::new(options.host.cache_dir());
    let manifest = match load_manifest(&args, &cache) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("Manifeste illisible : {error}");
            None
        }
    };
    match &manifest {
        Some(m) => eprintln!("Manifeste : {} jeux. {MANIFEST_ATTRIBUTION}", m.len()),
        None => eprintln!("Pas de manifeste (essayer --download) : heuristique des prefix Proton seulement."),
    }
    options.manifest = manifest.as_ref();
    options.include_config = args.config;
    if !args.steam.is_empty() {
        options.steam_roots = Some(args.steam.clone());
    }

    let started = std::time::Instant::now();
    let report = scan(&options);
    let elapsed = started.elapsed();

    for install in &report.steam_installs {
        println!(
            "Steam : {} ({:?}), {} bibliothèque(s), {} compte(s)",
            install.root.display(),
            install.packaging,
            install.libraries.len(),
            install.users.len()
        );
    }
    if report.steam_installs.is_empty() {
        println!("Aucune installation de Steam trouvée.");
    }
    println!();
    for game in &report.games {
        let mut flags = Vec::new();
        if !game.installed {
            flags.push("désinstallé");
        }
        if game.steam_cloud {
            flags.push("Steam Cloud");
        }
        if game.needs_confirmation() {
            flags.push("à confirmer");
        }
        if game.key_collision {
            flags.push("clé en double");
        }
        if game.registry_ignored {
            flags.push("registre ignoré");
        }
        println!(
            "{:<40} {:<28} {:?}/{:?} {} fichier(s), {}{}",
            game.name,
            game.key.to_string(),
            game.source,
            game.confidence,
            game.files.len(),
            human_size(game.total_size()),
            if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            }
        );
        if args.files {
            for file in &game.files {
                println!("    {}  ←  {}", file.logical, file.path.display());
            }
        }
    }
    for orphan in &report.orphan_prefixes {
        println!(
            "Prefix sans jeu : {} ({})",
            orphan.path.display(),
            orphan.folder_labels.join(", ")
        );
    }
    for collision in &report.key_collisions {
        println!("Clé partagée {} : {:?}", collision.key, collision.games);
    }
    if !report.warnings.is_empty() {
        println!("\n{} avertissement(s) :", report.warnings.len());
        for warning in report.warnings.iter().take(20) {
            println!("  {warning:?}");
        }
    }
    let with_saves = report.games.iter().filter(|g| !g.files.is_empty()).count();
    println!(
        "\n{} jeu(x), {} avec des saves, en {:.0} ms.",
        report.games.len(),
        with_saves,
        elapsed.as_secs_f64() * 1000.0
    );
    ExitCode::SUCCESS
}
