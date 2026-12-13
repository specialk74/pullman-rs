//! Oltre al linker (come il template di esp-generate), legge `device.env`: la configurazione
//! del tabellone (Wi-Fi, paline, linee), che finisce nel binario come variabili d'ambiente di
//! compilazione (`env!` in src/config.rs). Stesso sistema del firmware di cronotermo.
//! `DEVICE_ENV=altro.env` usa un altro file.
//!
//! `DEVICE_ENV=none` compila un firmware generico, senza configurazione né password: è quello
//! della CI, pubblicato nelle release GitHub e installato dal Raspberry Pi via OTA. Usa la
//! configurazione già salvata nella flash della scheda (src/storage.rs).
//! `PULLMAN_FW_VERSION` (dalla CI) è la versione scritta nel firmware; senza (flash via USB)
//! la si calcola da git come la CI, con un suffisso: vedi [`firmware_version`].

extern crate alloc;

// Lo stesso codice usato dal firmware: parser e regole delle impostazioni e delle fasce orarie.
#[allow(dead_code)]
#[path = "src/schedule.rs"]
mod schedule;
#[allow(dead_code)]
#[path = "src/settings.rs"]
mod settings;

fn main() {
    linker_be_nice();
    device_config();
    firmware_version();
    if std::env::var("TARGET").unwrap_or_default().starts_with("xtensa") {
        check_xtensa_linker_available();
    }
    // make sure linkall.x is the last linker script (otherwise might cause problems with flip-link)
    println!("cargo:rustc-link-arg=-Tlinkall.x");
}

#[cfg(unix)]
fn check_xtensa_linker_available() {
    println!("cargo:rerun-if-env-changed=PATH");

    let target = std::env::var("TARGET").unwrap_or_default();
    println!(
        "cargo:rerun-if-env-changed={}",
        cargo_linker_env_var(&target)
    );

    let linker = xtensa_linker(&target);

    let error = match std::process::Command::new(&linker)
        .arg("--version")
        .output()
    {
        Ok(_) => return,
        Err(error) => error,
    };

    let export_file = std::env::var("HOME")
        .map(|home| format!("{home}/export-esp.sh"))
        .unwrap_or_else(|_| "$HOME/export-esp.sh".to_string());

    panic!(
        "Xtensa linker `{linker}` was not found in PATH or could not be executed: {error}.\n\n\
         Xtensa targets on Unix require espup's environment export file to be sourced before building.\n\
         Try: `source {export_file}`\n\n\
         If the export file does not exist, run `espup install` first.\n\
         For more details, see:\n\
         https://github.com/esp-rs/espup?tab=readme-ov-file#environment-variables-setup"
    );
}

#[cfg(not(unix))]
fn check_xtensa_linker_available() {}

#[cfg(unix)]
fn xtensa_linker(target: &str) -> String {
    if let Some(linker) = cargo_configured_linker(target) {
        return linker;
    }

    target
        .strip_prefix("xtensa-")
        .and_then(|target| target.strip_suffix("-none-elf"))
        .map(|chip| format!("xtensa-{chip}-elf-gcc"))
        .unwrap_or_else(|| "xtensa-esp32-elf-gcc".to_string())
}

#[cfg(unix)]
fn cargo_configured_linker(target: &str) -> Option<String> {
    std::env::var(cargo_linker_env_var(target)).ok()
}

#[cfg(unix)]
fn cargo_linker_env_var(target: &str) -> String {
    let target = target.replace('-', "_").to_ascii_uppercase();
    format!("CARGO_TARGET_{target}_LINKER")
}

fn linker_be_nice() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        let kind = &args[1];
        let what = &args[2];

        match kind.as_str() {
            "undefined-symbol" => match what.as_str() {
                what if what.starts_with("_defmt_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `defmt` not found - make sure `defmt.x` is added as a linker script and you have included `use defmt_rtt as _;`"
                    );
                    eprintln!();
                }
                "_stack_start" => {
                    eprintln!();
                    eprintln!("💡 Is the linker script `linkall.x` missing?");
                    eprintln!();
                }
                what if what.starts_with("esp_rtos_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `esp-radio` has no scheduler enabled. Make sure you have initialized `esp-rtos` or provided an external scheduler."
                    );
                    eprintln!();
                }
                "embedded_test_linker_file_not_added_to_rustflags" => {
                    eprintln!();
                    eprintln!(
                        "💡 `embedded-test` not found - make sure `embedded-test.x` is added as a linker script for tests"
                    );
                    eprintln!();
                }
                "free"
                | "malloc"
                | "calloc"
                | "get_free_internal_heap_size"
                | "malloc_internal"
                | "realloc_internal"
                | "calloc_internal"
                | "free_internal" => {
                    eprintln!();
                    eprintln!(
                        "💡 Did you forget the `esp-alloc` dependency or didn't enable the `compat` feature on it?"
                    );
                    eprintln!();
                }
                _ => (),
            },
            // we don't have anything helpful for "missing-lib" yet
            _ => {
                std::process::exit(1);
            }
        }

        std::process::exit(0);
    }

    // gcc (Xtensa) vuole l'opzione del linker con -Wl, rust-lld (RISC-V) senza
    let prefix = if std::env::var("TARGET").unwrap_or_default().starts_with("xtensa") {
        "-Wl,"
    } else {
        ""
    };
    println!(
        "cargo:rustc-link-arg={prefix}--error-handling-script={}",
        std::env::current_exe().unwrap().display()
    );
}

/// File che fanno parte del firmware: come in .github/workflows/ci.yml, che ne prende
/// l'ultimo commit per la versione delle release.
const FIRMWARE_PATHS: &[&str] = &["src", "Cargo.toml", "Cargo.lock", "build.rs", ".cargo", "partitions.csv", "rust-toolchain.toml"];

/// `PULLMAN_VERSION`, la versione scritta nel firmware:
/// - dalla CI (`PULLMAN_FW_VERSION`): quella della release, es. `0.1.14`;
/// - compilato a mano: la versione della release con lo stesso codice più `-dev`
///   (es. `0.1.14-dev`), oppure `-mod` se ci sono modifiche non ancora committate;
/// - senza git: quella di Cargo.toml con `-dev`.
fn firmware_version() {
    println!("cargo:rerun-if-env-changed=PULLMAN_FW_VERSION");
    if let Some(v) = std::env::var("PULLMAN_FW_VERSION").ok().filter(|v| !v.is_empty()) {
        println!("cargo:rustc-env=PULLMAN_VERSION={v}");
        return;
    }
    // Si ricalcola a ogni commit e a ogni modifica del firmware.
    for path in FIRMWARE_PATHS.iter().chain(&[".git/HEAD", ".git/refs", ".git/packed-refs", "tools/version.sh"]) {
        if std::path::Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let version = git_version().unwrap_or_else(|| format!("{}-dev", env!("CARGO_PKG_VERSION")));
    println!("cargo:rustc-env=PULLMAN_VERSION={version}");
}

fn git_version() -> Option<String> {
    let run = |cmd: &str, args: &[&str]| -> Option<String> {
        let out = std::process::Command::new(cmd).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let mut log = vec!["log", "-1", "--format=%H", "--"];
    log.extend(FIRMWARE_PATHS);
    let commit = run("git", &log)?;
    let base = run("bash", &["tools/version.sh", &commit])?;
    // --no-optional-locks: git status non riscrive l'indice (rifarebbe girare build.rs)
    let mut status = vec!["--no-optional-locks", "status", "--porcelain", "--untracked-files=no", "--"];
    status.extend(FIRMWARE_PATHS);
    let modified = !run("git", &status)?.is_empty();
    Some(format!("{base}-{}", if modified { "mod" } else { "dev" }))
}

fn device_config() {
    let path = std::env::var("DEVICE_ENV").unwrap_or_else(|_| "device.env".into());
    println!("cargo:rerun-if-env-changed=DEVICE_ENV");
    if path == "none" {
        println!("cargo:rustc-env=CFG_GENERIC=1");
        for (k, default) in settings::KEYS {
            println!("cargo:rustc-env=CFG_{k}={default}");
        }
        return;
    }
    println!("cargo:rustc-env=CFG_GENERIC=0");
    println!("cargo:rerun-if-changed={path}");
    println!("cargo:rerun-if-changed=src/settings.rs");
    println!("cargo:rerun-if-changed=src/schedule.rs");
    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!("{path}: {e}\nCopia device.env.example in device.env e completalo.")
    });

    // Un errore di battitura blocca la compilazione invece di comparire solo sul display.
    let values = settings::parse(&content).unwrap_or_else(|e| panic!("{path}: {e}"));
    let values = settings::with_defaults(values);
    if let Err(e) = settings::validate(&values) {
        panic!("{path}: {e}");
    }
    for (k, v) in values {
        println!("cargo:rustc-env=CFG_{k}={v}");
    }
}
