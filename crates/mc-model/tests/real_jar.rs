//! Runtime test against the real client jar. Skipped when the jar or the
//! data-generator reports are absent (the no-Mojang-data rule).
//!
//! Resolves every block state, prints counts, and dumps a few blocks to a
//! git-ignored folder for eyeballing.

use std::path::PathBuf;
use std::time::Instant;

use mc_data::DataRegistry;
use mc_model::{JarSource, ModelLibrary};

fn jar_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    let jar = PathBuf::from(appdata)
        .join(".minecraft")
        .join("versions")
        .join("26.3")
        .join("26.3.jar");
    jar.is_file().then_some(jar)
}

fn reports_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../cache/data-generator/reports")
}

#[test]
fn resolve_all_states_and_dump() {
    let Some(jar) = jar_path() else {
        eprintln!("skipping: no 26.3 client jar");
        return;
    };
    let reports = reports_dir();
    if !reports.join("blocks.json").is_file() {
        eprintln!("skipping: no data-generator reports");
        return;
    }
    let registry = DataRegistry::load(&reports).expect("registry");
    let source = JarSource::open(&jar).expect("jar source");

    let start = Instant::now();
    let library = ModelLibrary::load(&source, &registry);
    let load = start.elapsed();

    println!("states:      {}", library.total());
    println!("resolved:    {}", library.resolved());
    println!("fallback:    {}", library.fallback());
    println!("textures:    {}", library.distinct_texture_count());
    println!("load time:   {:.1} ms", load.as_secs_f64() * 1000.0);
    println!("failures:    {}", library.failures().len());
    for failure in library.failures().iter().take(20) {
        println!("  {}: {}", failure.block, failure.detail);
    }

    // Approximate memory used by baked models.
    let quads: usize = (0..library.total() as i32)
        .map(|state| library.get(state).quads.len())
        .sum();
    let bytes = library.total() * std::mem::size_of::<mc_model::BakedModel>()
        + quads * std::mem::size_of::<mc_model::Quad>();
    println!(
        "baked memory: ~{:.1} KiB ({} quads)",
        bytes as f64 / 1024.0,
        quads
    );

    // Dump a few blocks for eyeballing.
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/model-dump");
    std::fs::create_dir_all(&out).expect("dump dir");
    let samples: &[(&str, &[(&str, &str)])] = &[
        ("minecraft:stone", &[]),
        ("minecraft:grass_block", &[]),
        (
            "minecraft:oak_stairs",
            &[("facing", "east"), ("half", "top"), ("shape", "straight")],
        ),
        (
            "minecraft:oak_fence",
            &[
                ("north", "true"),
                ("east", "true"),
                ("south", "false"),
                ("west", "false"),
            ],
        ),
        ("minecraft:oak_log", &[("axis", "x")]),
        ("minecraft:torch", &[]),
        ("minecraft:short_grass", &[]),
        ("minecraft:glass_pane", &[]),
        ("minecraft:water", &[]),
    ];
    for (name, props) in samples {
        let Some(state) = registry.state_for(name, props) else {
            println!("dump {name}: no such state");
            continue;
        };
        let baked = library.get(state);
        let mut text = format!("block {name} props={props:?} state={state}\n");
        text.push_str(&format!(
            "layer={:?} full_cube={} textures={:?}\n",
            baked.layer, baked.is_full_cube, baked.textures
        ));
        for quad in &baked.quads {
            text.push_str(&format!(
                "  {:?} tex={} tint={:?} cull={:?} shade={} uv={:?}\n",
                quad.direction, quad.texture, quad.tintindex, quad.cullface, quad.shade, quad.uv
            ));
        }
        std::fs::write(out.join(format!("{}.txt", name.replace(':', "_"))), text)
            .expect("write dump");
    }
    println!("dumped samples to {}", out.display());
}
