//! Links the kernel with linker.ld and builds the user programs it embeds.
//!
//! User programs are a separate workspace (user/) compiled for
//! riscv64imac-unknown-none-elf into target/user. A nested cargo invocation
//! with its own target directory avoids contending for this build's lock.

use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const USER_TARGET: &str = "riscv64imac-unknown-none-elf";

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    println!(
        "cargo:rustc-link-arg-bins=-T{}",
        dir.join("linker.ld").display()
    );
    println!("cargo:rerun-if-changed=linker.ld");

    let root = dir.parent().unwrap();
    let user = root.join("user");
    let target_dir = root.join("target").join("user");
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.current_dir(&user)
        .args([
            "build",
            "--release",
            "--target",
            USER_TARGET,
            "--target-dir",
        ])
        .arg(&target_dir)
        // Cargo parses this script's stdout; keep the child's off it.
        .stdout(Stdio::null());
    // Settings that belong to the outer (kernel) build, not the user one.
    for var in [
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTFLAGS",
        "CARGO_BUILD_TARGET",
        "CARGO_TARGET_DIR",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTC_WRAPPER",
    ] {
        cmd.env_remove(var);
    }
    let status = cmd.status().expect("could not run cargo for user programs");
    assert!(status.success(), "building user programs failed");

    for p in [
        "user/src",
        "user/Cargo.toml",
        "user/link.ld",
        "user/build.rs",
        "kcore/src",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(p).display());
    }
    println!(
        "cargo:rustc-env=STRATA_USER_BIN_DIR={}",
        target_dir.join(USER_TARGET).join("release").display()
    );
}
