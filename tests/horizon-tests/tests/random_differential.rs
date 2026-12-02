//! Differential test: run the real JDK's `java.util.Random` (via a tiny
//! compiled harness) and compare its output live against mc-core's
//! `JavaRandom`. Skipped with a notice when javac/java are not on PATH.
//!
//! `java.util.Random` is a JDK class, not Mojang code, so this harness
//! does not involve any game files.

use std::path::PathBuf;
use std::process::Command;

use mc_core::random::JavaRandom;
use serde_json::Value;

const HARNESS_SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/java/GenRandomFixtures.java"
);

fn find_tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join(&exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[test]
fn differential_against_real_java_when_available() {
    let Some(javac) = find_tool("javac") else {
        eprintln!("skipping: javac not found on PATH (fixture tests still verify the LCG)");
        return;
    };
    let Some(java) = find_tool("java") else {
        eprintln!("skipping: java not found on PATH");
        return;
    };

    let out_dir = std::env::temp_dir().join("horizon_differential_random");
    std::fs::create_dir_all(&out_dir).expect("create temp dir");

    let compile = Command::new(&javac)
        .arg("-d")
        .arg(&out_dir)
        .arg(HARNESS_SOURCE)
        .output()
        .expect("spawn javac");
    assert!(
        compile.status.success(),
        "javac failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = Command::new(&java)
        .arg("-cp")
        .arg(&out_dir)
        .arg("GenRandomFixtures")
        .output()
        .expect("spawn java");
    assert!(
        run.status.success(),
        "harness failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let stdout = String::from_utf8(run.stdout).expect("harness output is UTF-8");
    let root: Value = serde_json::from_str(&stdout).expect("harness emits valid JSON");
    assert_eq!(root["has_gaussian"], true, "harness must emit gaussians");

    let cases = root["cases"].as_array().expect("cases array");
    assert!(!cases.is_empty());

    for case in cases {
        let seed = case["seed"].as_i64().expect("seed");
        let mut rng = JavaRandom::new(seed);

        for expected in case["next_bits31"].as_array().unwrap() {
            assert_eq!(
                rng.next_bits(31),
                expected.as_i64().unwrap() as i32,
                "next(31), seed {seed}"
            );
        }
        for expected in case["next_bits16"].as_array().unwrap() {
            assert_eq!(
                rng.next_bits(16),
                expected.as_i64().unwrap() as i32,
                "next(16), seed {seed}"
            );
        }
        for expected in case["next_int"].as_array().unwrap() {
            assert_eq!(
                rng.next_i32(),
                expected.as_i64().unwrap() as i32,
                "nextInt(), seed {seed}"
            );
        }
        for expected in case["next_int_bound_10"].as_array().unwrap() {
            assert_eq!(
                rng.next_i32_bound(10),
                expected.as_i64().unwrap() as i32,
                "nextInt(10), seed {seed}"
            );
        }
        for expected in case["next_int_bound_97"].as_array().unwrap() {
            assert_eq!(
                rng.next_i32_bound(97),
                expected.as_i64().unwrap() as i32,
                "nextInt(97), seed {seed}"
            );
        }
        for expected in case["next_long"].as_array().unwrap() {
            assert_eq!(
                rng.next_i64(),
                expected.as_i64().unwrap(),
                "nextLong(), seed {seed}"
            );
        }
        for num in case["next_double_num"].as_array().unwrap() {
            let num = num.as_i64().unwrap();
            let expected = (num as f64) * (1.0 / ((1u64 << 53) as f64));
            assert_eq!(rng.next_f64(), expected, "nextDouble(), seed {seed}");
        }
        for num in case["next_float_num"].as_array().unwrap() {
            let num = num.as_i64().unwrap();
            let expected = (num as f32) / (1u32 << 24) as f32;
            assert_eq!(rng.next_f32(), expected, "nextFloat(), seed {seed}");
        }
        for expected in case["next_gaussian"].as_array().unwrap() {
            let expected: f64 = expected.as_str().unwrap().parse().expect("decimal");
            assert_eq!(rng.next_gaussian(), expected, "nextGaussian(), seed {seed}");
        }
    }
}
