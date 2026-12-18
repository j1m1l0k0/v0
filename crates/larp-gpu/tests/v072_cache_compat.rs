//! Release guard for v0.7.2 (eeb86ae). Run after building larp with the release DXC.
//! Set JULIA_SHADER_REPLACE_DIR to check a staged package instead of the build tree.
//! Before building, use `-- --skip shipped_replacements` to check just the source invariants.
//! A new executable still changes the manifest identity. These checks guard the
//! formats and key inputs, not actual driver acceptance or a warm launch.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

include!("../src/retired_shaders.rs");

const SHADER: &str = include_str!("../src/shader_cache.rs");
const MANIFEST: &str = include_str!("../src/pipeline/manifest.rs");
const BLOBS: &str = include_str!("../src/pipeline/blobs.rs");
const CREATED: &str = include_str!("../src/pipeline/created.rs");
const SAMPLERS: &str = include_str!("../src/pipeline/samplers.rs");
const MAKE: &str = include_str!("../src/pipeline/make.rs");
const HOST: &str = include_str!("../src/pipeline/host.rs");

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

#[test]
fn disk_formats() {
    for (source, declaration) in [
        (SHADER, r#"const MAGIC: &[u8; 4] = b"VSH5";"#),
        (SHADER, "CacheKey::for_version(id, 2, &input)"),
        (
            MANIFEST,
            r#"const FILE_PREFIX: &str = "warm-manifest-v2-";"#,
        ),
        (MANIFEST, r#"const MAGIC: &[u8; 8] = b"VICMAN02";"#),
        (MANIFEST, r#"const VERSION: &[u8] = b"warm-manifest-v2";"#),
        (MANIFEST, "const IDENTITY: usize = 32;"),
        (MANIFEST, "const HEADER: usize = MAGIC.len() + IDENTITY;"),
        (MANIFEST, "const RECORD: usize = 32;"),
        (BLOBS, r#"const TAG: &[u8; 8] = b"VICBLOB1";"#),
        (BLOBS, "const HEADER: usize = 8 + 8 + 16;"),
        (CREATED, r#"const TAG: &[u8; 8] = b"VICPSOS1";"#),
        (CREATED, r#"const SHADERS_TAG: &[u8; 8] = b"VICPSHD1";"#),
        (
            CREATED,
            r#"const STAGES: [&str; 8] = ["vertex", "pixel", "domain", "hull", "geometry", "compute", "amplification", "mesh"];"#,
        ),
        (SAMPLERS, "const GENERATION: u32 = 1;"),
        (
            HOST,
            "Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,",
        ),
    ] {
        assert!(
            source.lines().any(|line| line.trim() == declaration),
            "changed v0.7.2 declaration: {declaration}"
        );
    }
    let key = larp_pipeline::CacheKey::for_version("shader.dxil", 2, b"v072");
    assert_eq!(
        key.to_hex(),
        "0c0ea0fe3bb6cd93cb1ae92edfbc83b044a9e31106b0912894c3b327ae465a83"
    );
}

// Conservative source snapshots. Normalize checkout line endings and frame
// inputs separately so moving bytes from one input to the next is visible.
fn pin(label: &str, inputs: impl IntoIterator<Item = impl AsRef<str>>, expected: &str) {
    let mut hash = blake3::Hasher::new();
    for input in inputs {
        let text = input.as_ref().replace("\r\n", "\n");
        hash.update(&(text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    let actual = hash.finalize().to_hex();
    assert_eq!(actual.as_str(), expected, "{label} changed since v0.7.2");
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            paths.extend(files(&entry.path()));
        } else {
            paths.push(entry.path());
        }
    }
    paths.sort();
    paths
}

#[test]
fn translation_inputs() {
    // build() hashes both the translator and shader_cache.rs itself.
    pin(
        "translator",
        larp_shader::sources().iter().copied().chain([SHADER]),
        "a7dac041e3df8e9cc555652debd5b45a2a538da43380cf9d1ec77c1456a9d56b",
    );
    // Per-program rules are deliberately excluded from sources().
    let src = repo().join("crates/larp-shader/src/emit");
    let rules = files(&src.join("by_hash"))
        .into_iter()
        .filter(|path| {
            path.extension().is_some_and(|e| e == "rs")
                && !path.ends_with("reflection_tests.rs")
                && !path.ends_with("sun_tile_tests.rs")
        })
        .chain([src.join("sites/table.rs")])
        .map(|path| fs::read_to_string(path).unwrap());
    pin(
        "per-program rules",
        rules,
        "1ecfd90f17004b488ba8774d1112e7d8ed2efbe67730d8f4d8fa1e1e7710df97",
    );
}

// The private key builders have no single version number. Limit the snapshots
// to the relevant sections so e.g. changing the worker queue stays possible.
fn section<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let from = source
        .find(start)
        .unwrap_or_else(|| panic!("missing {start}"));
    source[from..]
        .split_once(end)
        .unwrap_or_else(|| panic!("missing {end} after {start}"))
        .0
        .trim_end_matches('\r')
}

#[test]
fn pipeline_keys() {
    pin(
        "warm identity",
        [
            section(MANIFEST, "impl Parts {", "fn exe_hash()"),
            section(
                include_str!("../src/shader_replace.rs"),
                "pub(crate) fn identity()",
                "fn folder()",
            ),
        ],
        "866c7800219793452cc6edc42e76f45e005a403ec89d7983b3fbdfadf15f8454",
    );
    pin(
        "pipeline keys",
        [
            section(MAKE, "pub(crate) fn key_of", "\n}"),
            section(MAKE, "fn quad_key(", "\n}"),
            section(BLOBS, "pub(crate) fn name(", "\n}"),
            section(BLOBS, "fn path_of(", "\n}"),
            section(CREATED, "const FILE:", "const STAGES:").trim(),
            section(HOST, "pub(crate) fn describe(", "#[cfg(test)]"),
        ],
        "3f88bd2a41c58cf2603f4537b4f6b412052103f0639891dc9adc1b25206f0fc0",
    );
    // Stage selection, shared SRVs and descriptor flags affect the serialized
    // root even before the first root parameter is pushed. Start at fn build(
    // because HostPipeline::new intentionally routes only the two NVIDIA
    // sun-tile compute shaders to lean=true without altering fn build or any
    // other pipeline's root signature or blob key.
    pin(
        "root signature and blob inputs",
        [
            section(HOST, "const RECTANGLES:", "pub(crate) struct Stage"),
            section(HOST, "pub(crate) fn table_srv_range_flags(", "\n}"),
            section(HOST, "fn build(", "let make = |desc:"),
            section(HOST, "fn code_bytes", "\n#[cfg(test)]"),
        ],
        "2db24ab6b9c578f2bef43044a744bf9f8885f3d6af634f52947f96402f68a82c",
    );
    // Include the conversion both to and from sampler words, as well as
    // the ordered table and the places appended to the serialized root.
    pin(
        "static sampler encoding",
        [section(SAMPLERS, "type Words =", "\n#[cfg(test)]")],
        "f99588b336a0e6b8f8b66db2048ef456994e962af844fb600fd60c07dd059fa1",
    );
    // Identical keys still miss if the blob payload format moves. The
    // entries folder now holds a VODKAPAK (`cache.pak`) beside the loose
    // files of the earlier layout, which are still read (07e4726), so the
    // directory half of this snapshot follows that deliberate change; the
    // legacy read path itself is covered by the blobs tests.
    pin(
        "pipeline blob directory and payload",
        [
            section(
                BLOBS,
                "pub fn use_pipeline_cache(",
                "pub(crate) fn save_created(",
            ),
            section(BLOBS, "const TAG:", "fn hex_pair("),
        ],
        "48150f6cd31e2f524ec507c7cedc60779faa4875fcab11e1fd53c705bea033ae",
    );
}

#[test]
fn replacement_inputs() {
    // A stale build tree must not hide a source edit, addition or removal.
    let dir = repo().join("shaders/replace");
    let sources = files(&dir)
        .into_iter()
        .filter(|path| path.extension().is_some_and(|e| e != "md"))
        .flat_map(|path| {
            [
                path.strip_prefix(&dir)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/"),
                fs::read_to_string(path).unwrap(),
            ]
        });
    let build = include_str!("../../../apps/larp/build.rs");
    pin(
        "replacement sources and compiler options",
        sources.chain([
            section(build, "const STAGES:", "fn modified(").to_owned(),
            section(build, "fn compile(", "fn stage_replacements(").to_owned(),
            section(build, "fn replacements()", "compile_pending(jobs,").to_owned(),
        ]),
        "75dc6b62de2c07781e4762cb034d72cb665f7faf13f6ceed367b55bf99a98d71",
    );
}

// larp-gpu has no SHA-256 dependency. Use one batch of the platform's
// checksum tool, with file names passed as data, never as shell code.
fn sha256(dir: &Path, names: &[String]) -> Vec<String> {
    #[cfg(windows)]
    let output = Command::new("powershell.exe")
        .current_dir(dir)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"$ErrorActionPreference = 'Stop'
            foreach ($name in $env:JULIA_HASH_FILES.Split('|')) {
                (Get-FileHash -LiteralPath $name -Algorithm SHA256).Hash.ToLowerInvariant()
            }"#,
        ])
        .env("JULIA_HASH_FILES", names.join("|"))
        .output()
        .unwrap();
    #[cfg(not(windows))]
    let output = Command::new("sha256sum")
        .current_dir(dir)
        .arg("--")
        .args(names)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let hashes: Vec<_> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().next().unwrap().to_owned())
        .collect();
    assert_eq!(hashes.len(), names.len());
    hashes
}

#[test]
fn shipped_replacements() {
    let package = std::env::var_os("JULIA_SHADER_REPLACE_DIR");
    let dir = package
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| repo().join("target/shader-replace"));
    assert!(
        dir.is_dir(),
        "missing {}: build larp first or set JULIA_SHADER_REPLACE_DIR to a staged shader-replace folder",
        dir.display()
    );
    let expected: BTreeMap<_, _> = SHA256SUMS
        .lines()
        .map(|line| {
            let (digest, name) = line.split_once("  ").unwrap();
            (name, digest)
        })
        .collect();
    assert_eq!(expected.len(), 182);
    let mut names = Vec::new();
    for path in files(&dir) {
        let name = path
            .strip_prefix(&dir)
            .unwrap()
            .to_str()
            .unwrap()
            .replace('\\', "/");
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !matches!(
            ext.to_ascii_lowercase().as_str(),
            "dxil" | "views" | "interface" | "cbvs" | "srvs" | "tsrvs" | "tuavs"
        ) {
            continue;
        }
        // apps/larp builds retired shaders too. Only the packager excludes them.
        if package.is_none() && RETIRED.contains(&stem) {
            continue;
        }
        assert!(
            expected.contains_key(name.as_str()),
            "unexpected replacement: {name}"
        );
        names.push(name);
    }
    names.sort();
    for name in expected.keys() {
        assert!(
            names.binary_search_by(|s| s.as_str().cmp(name)).is_ok(),
            "missing replacement: {name}"
        );
    }
    for (name, digest) in names.iter().zip(sha256(&dir, &names)) {
        assert_eq!(
            digest,
            expected[name.as_str()],
            "v0.7.2 SHA-256 mismatch: {name}"
        );
    }
}

// From the published julia-ng-win64.zip (SHA-256
// 1409b689d96a380bb0b36298226e581eb538212732ccae8a753325f211e23760).
const SHA256SUMS: &str = "\
de3daa9ed4448c0a306cff3dc79f18f15428899816ecbdde098fea1123be51bd  002e93a6cc2aa355.compute.dxil
1d48092f7ddacfac7162f30d7f12e4801a52840c5072d732af0931e748c80908  002e93a6cc2aa355.compute.interface
7126f85a9f064e7dccc50e3bb2ebbce23331ecee544da7cb6b2c5ff1f0e739bb  002e93a6cc2aa355.compute.views
a816d566d25a98d70a5fdb757559012719fc289640f4438aa50d3e69509e1c3c  02737aba304c298a.compute.dxil
877c95c95cdf63b96a6f7a9369f70e439598fe886a46930c163bd4e344c05c1c  02737aba304c298a.compute.views
26f77c07f86637ee3987ef438ac2899547018e2e54ed160f49fa37889f92f84f  07c93bfb77fecebb.compute.dxil
f075e8bae00fd0f80d636bb15bf5c68c0ea430870de2efdfc5ce2fcf6fff67c3  07c93bfb77fecebb.compute.interface
73129455323847d38a3d3d6e7b79b5e841417beaf42933924bacb4298f336391  07c93bfb77fecebb.compute.views
f18974b2d75cbb4a7914078a9403428b71c0850f100ac00615c3a9035e9e2e7d  07fb4c723c4241ed.compute.dxil
fc22d5847a358bc57bb6d5b33ffe8f093d4487eff3c8bdcf0017e62ddc16e594  0873f80dd84a3c5c.compute.dxil
3d6eeba8a1ab25a37a93877f12d2abe8bf2e5465a24ad2bb7d787597a8197656  0873f80dd84a3c5c.compute.views
b3ccb33bf8dee58a08ce6980ff7f1a7d05f230484ba3afa977f4db0e0b1d7484  08e50a381bf0a55d.compute.dxil
bffc79f1ff487e6dc688aed8c5eec8148b18389bd6a3385b14e075730956fb8a  08e50a381bf0a55d.compute.views
e18d7675be3fe02bafd37e77da180ede343d36c1f28a7ff10d3b4bbd6062cca3  0908c3a85098c08c.compute.dxil
ee22288faafb63950e59a6386ece66719fa1995cbd631f997db21ac5404f8b44  0aa7934094794dbf.compute.dxil
63cf667104a90d0ac6fdd27801d77fab2b4cefb508df65b0ff4704e0fe6fda1f  0e64f14fae060d04.compute.dxil
6c1730e02e084751a8e948605ee01fc74906234b8651b189ded108857b2e9f09  0e64f14fae060d04.compute.interface
5312edea3305fcc21165bee3dec7f9f8ace21897573f022766e16e78ec945c15  0e64f14fae060d04.compute.views
7357a5d9a47e6cac913560451a0b63c9aaaa88b9caeab0f420ad92e5253cd625  0f9382de73901605.compute.dxil
fc87b032423b103b21b45605e9016f95818075f9f88d8a8988c86debd7abd273  0f9382de73901605.compute.views
2dca5f84380c8bac8de3f601498e2893535ecdc7658463f48461d069f0bdc488  0fa0a1fcb90a8d21.compute.dxil
b53ca1d46d93935af99bc2546eb26e808c3d7d531e00f7fda4f7da682762cdfb  0fa0a1fcb90a8d21.compute.views
c8b62a1eb34995a03d110cd3c3a23d278e9ae392687ca9e7e2ed36047b071525  1250dc0656b3c091.compute.dxil
2f3cfc3457fca89e447a4d5699b0f5c7e7948cc7f3088dea93697047c05056fd  1250dc0656b3c091.compute.views
a18afaaec5b07e741e5f7ff2a1e2c689f2a79f6e52138afaf46c9113b0d82a83  136986812880cead.compute.dxil
0e64167f4421b4d21ebae25806494f873bf8be56dd164df7ee9ca9d982cf5626  17829ac71aab4e8d.compute.dxil
7bb487730bb950575d38746ffb8f4e572831a30d0ed40f514c53f6cac51c47b3  17829ac71aab4e8d.compute.views
4fda3d7a6f808d71c5fba0b600c0008e4ef76138248e7918ecd1ea34c8fb9d1a  191ecaed66eea3b1.compute.dxil
b168302fea8bf1c70e9805c1863323992486e8356960153581df225090286c80  1aa247ed3653b616.compute.dxil
77d4d84216f4e3df078fcd687e597dcff446351456d765f1f5b5e4679ea346c1  1f1fbd86759b3da2.compute.dxil
2a22fb4aa058ab2a4bc65d925ba878e2d9af429163cae9f35313a8f83dacc719  221925bf9ed4e06e.compute.dxil
2a0ecaa86cd4df8c4137b1324b4a79e250f4e1b2e5676fff6e16de41ccbbac05  221925bf9ed4e06e.compute.views
dfe47a046771e2ef0d32aa97f95b4f0436aff1466c0e82d0cba770dfaa011088  22f3f0f74693bff9.compute.dxil
e45bc155913b06ad959604772748922894ed611a430f1bec46feeef4ca81eccf  22f3f0f74693bff9.compute.views
2b2144a46ffd536f288755d332279e9993db13b7069d1c43dccbfabd9aa756bf  2561af9577c47289.compute.dxil
282fa27320b215a4f5b8294153806698c27e9cd1b0fa0045860c7d66b6979456  2dc364df5d3278b8.compute.cbvs
1dead51cd3fc111835d5cf7c31b7a7948781802631873f1af435b88f3099fa60  2dc364df5d3278b8.compute.dxil
49d33864a5f0212313268e5a7076e6f658da884ccde93cf7d4698b3acfbbf9de  2dc364df5d3278b8.compute.srvs
352cb22744cb5aed96288cca5f19ca7aeb452bf7a818a88a30f05efd66289281  2dc364df5d3278b8.compute.tsrvs
aa3bf41c5350eb4b7e634c7966d0e80aae2fe4579a1814f0b7a6bd722f3919be  2dc364df5d3278b8.compute.tuavs
6e13546c0cafea6173ccacf091d0d704ffa593f709242859c10b59b88adb04f5  306e8053bb5c7b83.compute.dxil
f3ad218639a6aad1a8110a4f27006ce13f083bad981818e0b0377a8d49ab2b23  306e8053bb5c7b83.compute.views
9a134469c1f4a7fb99836716156a1e447a0d028570c46be6d90446c638a9112e  32ed072b9f845048.compute.dxil
d913c2d182243a86697638bccffd4e40758be4360444768a9152bdd06361fd06  32ed072b9f845048.compute.views
65dd39cfd716cd51553edbd636b15efe9f2475244fedfa4d516495a552461114  34fb51b8a0312e82.compute.cbvs
00abc2bb5426b86056f16736fb7ce2ac74ccbe4d5bf96186959e2dd3f50785f4  34fb51b8a0312e82.compute.dxil
cc9c2c8fe03354a93e6d2c9442d67e9eda41d5a4bad127119ec36cf642064687  34fb51b8a0312e82.compute.srvs
1c3a2c9faab01c94adf4a9495d6518dee9b26623a3b998d4aeea1ee73443bd50  34fb51b8a0312e82.compute.tsrvs
d9a3b2e6824862728c862be06626eacfe1fda6fae29d0c1c665e1f35f43b89c3  34fb51b8a0312e82.compute.tuavs
040ec00cc72cc7b45c70964a99d4e1aa2eba1f716b9c0e292a1dd13397d0131e  3592426e3e9142d8.compute.dxil
ef51106a7e4d434224cbc6ca94d441c1a76a22c0bbd2acdf470e68788b80bc46  3592426e3e9142d8.compute.views
3b53c1c7f081705d300e1a8abbae95c43cdb97d7d6e8e8878b1bcbf793515b55  36f04a4ed0ad1d9b.compute.dxil
7d23429092f44a34548ea7896c60b10db63a38acf41884b1f19c1b79c105e2cf  36f04a4ed0ad1d9b.compute.views
9cd8c4f5acb5f943bee9ef57f21b8e96c2a7cc2fa0924d13201fa6fad1c1049c  381ef16494cc782d.compute.dxil
e0587003be55432308f06ff4043d1c93174446c5938a08c7932a9a1da9b3e260  381ef16494cc782d.compute.views
43ab911f648c6fa05207b17e81485e1828f09c8242cb12229c8499aef1266de6  3adb6fc86da11a5b.compute.dxil
38ea977e8549d83e71b7aabacd7689a621fb180e33ca112d311fd536112090b3  3adb6fc86da11a5b.compute.views
9be5b46dd2af22a697318f03949b3336a07c46ddc03c6c66364efe3f5a13d028  3d121c93c7f9a057.compute.dxil
39b1371c4493b018e14ecbbd2ff75e078da5656bcf1cf88e771899b534ea5d15  3d121c93c7f9a057.compute.views
4aebe497dd67a11a3b28509c044a0e7d97aa61d3c994a065f9d6644d76362d47  41d9434155880e8a.compute.dxil
c759c0fa0ba6fc056f8573176b3271844c9d38b0799d40627e921e394a871bda  41d9434155880e8a.compute.views
3ea54ba5b15b6269b824bb10e53a69ff17875d3a841d0f448b61c6b6eb412b9c  43ce3255529b200a.compute.dxil
e16d4b6d9b6f933e4adc3e728f59c208b6e1a345410972dd846021292d2ca3c5  43ce3255529b200a.compute.views
dc8a61ce561ac1f01c03a85095ae631c1f84c4860f216e32fd79fb8932801144  47c46db387f30d7e.compute.dxil
8a89cb407d20fccec866b7b1df8ff997a4498619b8cf363cdcfa4e2e435b7c09  47c46db387f30d7e.compute.views
336c32ba82b94e7b172ca32bb59f9b5dfa8067a4257caa1dacde4c4dc33b606c  4e816e1ef600ddcf.compute.dxil
6395f1a1c9fdeb8ee5bb9c76e8d90a10f74b9d63c0360a5978ed3a53b11d8c28  4e816e1ef600ddcf.compute.views
dd51702e3d325fa83c6bb70f02234b0ea7253d12e3fe7d9ea28316df8f788886  51ada146938b49a2.compute.dxil
3d6eeba8a1ab25a37a93877f12d2abe8bf2e5465a24ad2bb7d787597a8197656  51ada146938b49a2.compute.views
d844d50d132dbb66030bf777045ab9c025401b03cb54fcde1be7ab41c34042b3  534b3645dd344ab2.compute.dxil
d3d8acbaff7af277f5d0b1bae6ae85a88b1fa298cee556bc839ee96e7387ccc3  534b3645dd344ab2.compute.views
8212fde51f65f11d4f92d88e9d8f7c294a0c70e34a7cf689cde7b69e9d4272ae  559d9f0184e15fe3.compute.dxil
db10a48d6a086b51257543c7d3d2da86e28c138125ab7ceb1859ca92b31fb7b6  559d9f0184e15fe3.compute.views
a8e5df7a39f600e241f1504795f05451db1d7adbdcc3e50387514cccb8f1134b  5f13c9550dc4ab39.compute.dxil
f1903fdc38e9a6facfbe02204bc8f6924651508acbf4b20beeb786a6a24b726e  5f13c9550dc4ab39.compute.views
a138cc76dc1d4d4c33a14a3fda1dc5141a307986312650444141689cf2e52635  645f920002a6a43f.compute.dxil
1f85d50d059838331326db437973151d08f2c38c06f85f00938ef58c51c0970d  645f920002a6a43f.compute.views
4ea09ac3276ed428362a11e0b8a123d71b35fe67c1252d5663dd35e00d00cb0a  6871d6e4b3ac9a10.compute.dxil
14f776ab49318aed18cd36f4d4c8ab767907c90a9afa06569c1baa8b07b3182c  693d1d787d4a22eb.compute.dxil
682e4e34d150c0028d266860a2f601e2c487b8598e93676371ccc8ec6546fd96  693d1d787d4a22eb.compute.views
4ba11031f0145576ead534b30daf73d8cf3427e4df06f70b9bf598b7cd28f9e6  6d7fe7745ab9c6d8.compute.dxil
ac1d543e36c1e554482959087b2e367f8136394d2b7c2c1e0b35d5b323d24ad7  6d7fe7745ab9c6d8.compute.views
e6c0d426e3de539a423d71b26f4214dded58c7a2473dc3ea453c6bad017c01dd  7c1419b5888b6d38.compute.dxil
3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c  7c649c422f6208e4.pixel.dxil
d6871bca3c9ad4e1cb0b14dcfd511f26d135b71532ab6f8bcb0e0ce587528455  7ec122fc9eedf367.compute.dxil
57617723f910e011eba98652829bc17e23253fce4e69a800bcd22895841fc27b  7ec122fc9eedf367.compute.views
ca13b230d9c1cbb77cb2b1e48fcccb53a7cc0339acd7968c6094f67bdbdde70c  813783478ebb80e6.compute.dxil
d81c1849900a9777cb9f8caebf042117d74818e1e19153d63e834d98acc1ca68  813783478ebb80e6.compute.views
805ccd02b248f8e0604219189e1b13f579d4d5ca395c8a421d6f4b4963f5e70e  881646f629ed5b13.compute.dxil
5427b56c951ebe9845073ddd634de502a206257fed4aefb63c590e8769adab5b  881646f629ed5b13.compute.views
5d373670e922246c49b846d7aceb607b84d1523874e9d18490f5b2512967c0fe  8e5d070d8d4793ea.compute.dxil
e015b0b586be0d04af7dc5b7ca47a604dda085d17eebb0e0d463b54efbbc4a77  8e5d070d8d4793ea.compute.views
2bc2c6622ee5ba9c828e5af93df8b1121d950ae5b5eeced709863e1bcb7cfeee  926c46bab3b86bd6.compute.dxil
f6a18ec0bbb2953207457cc2e9c29839d015702d8ac50a50d4323b4e7b90d7a5  940c2635dc1312f4.compute.cbvs
a51006becc1e6ade02297fd20beb8a7ce7adaf023b61b0d8f695f03919122e55  940c2635dc1312f4.compute.dxil
ec06d1c1466bb8cc5bfb3f3a3bd685288bb1825330e5c2e645a31b1ace71555b  940c2635dc1312f4.compute.srvs
df55959b639161038126d970cbce83c31a6d7a0c7df551c5c280b2dbabacdbdc  940c2635dc1312f4.compute.tsrvs
064060028e2014ad8e0afdf2bb4c95afc4dfad25ff0b39b7acfaa0becb24d94d  940c2635dc1312f4.compute.tuavs
8de0eb51ea9f26e480372046337db0ebbd893dda70c0551a34f4db8772f86494  96ccb14ef981fd85.compute.dxil
9149dad9066035885aa97213f3d0e42ce5d48ee798a0b89686e8ae928f9842b6  96ccb14ef981fd85.compute.interface
02ce8ca6372d63d428ff9e2c26f447514c62137041c8e04a74a7b89f24681280  96ccb14ef981fd85.compute.views
e66a81bddfeeaa03b1f306afc8d85043d3e886b9a8871f6d2c6c8ead0689f6a9  9701445db7a7e2f9.compute.dxil
9294c3485e21560c4508dea3087131c787e67404b244c06a5b22f47a2e2c266e  9701445db7a7e2f9.compute.views
3dd7f9e85f1f662c0311ab03e5f98e9034171673045e96f8f63f6def99a1d539  9ac4b1d124bf5473.compute.dxil
a1d61aee22cdf8252290c2ff1b55ef5fa7d313065f90048641194412848888f3  9ac4b1d124bf5473.compute.views
b5e3887eb4417a4ab9256bb5dc77f8db6831495d0e1c3b6b5e69a68e4c5fc93e  9ad3577822ed8af2.compute.dxil
a5b50ae1e3c75ac7b9b39d26b3af426399300f4b3cb539b5d2d0cfc5dda9de51  9ad3577822ed8af2.compute.views
70b85e3682abffb7e2afe04718ea78eeadbf78c5f7635c23614e55633b88a0b5  a10179ab7eda0dc3.compute.dxil
c24ae6b43243cb595dba289e468370713e01e3a98af8725f3a996817eb65ea4e  a1b20bc47e3c9597.compute.dxil
da9e937f22ae0d36e37f3c0269be7a1b117fc06308eb9a8ca7c96c852d722842  a1b20bc47e3c9597.compute.views
137fb01372d10cba41ab9a55e625188f0c4c7a9b78bca747c21e0df4fb8fc420  a1bf269d5b19f025.compute.dxil
e9824eed406c57bf1fdf534ec2b9eec782ca1053040653badf800a91ea6667b2  a25ed0e3d4d521ba.compute.dxil
1291679f57035327ba286a46fd7c16853991a33bc721b3721653a3efeb1de955  a41f0b553a07e79d.compute.dxil
b89462b632de3dfdbd2ce1eaf51ec9c988575c5ef64745a1d6b38cfdbbcecb87  a41f0b553a07e79d.compute.views
3778af35849992f2b1641bf4a498ff9ca052fc3b7b37d3dbb36565813bf62329  a74a0746279f960d.compute.dxil
bcb0bcdc4b73fb4cfd9268c1a4de907394b922de990cf7bafa27958d8b8115fb  a74a0746279f960d.compute.views
72ccbe68966be4de78f26cb19f94b992a4648241700f5be5eb39df271a4dc6d1  a96bb7e19625fc8d.compute.dxil
d978574555e3679ccebc4ad9a757836aa928804ee483191085be7b8ec2065361  a96bb7e19625fc8d.compute.views
c212c9e7635c9ee04bafdf7be0d0021700a700fda10b2147653c42e70ffbd7d4  aeb93e0888250bd3.compute.dxil
bcb0bcdc4b73fb4cfd9268c1a4de907394b922de990cf7bafa27958d8b8115fb  aeb93e0888250bd3.compute.views
3ad7cc0fd3a05b143e66f68b75913da87566c7a8cd6ae5fcee9fc8d99f478514  afeea48bbb9913ad.compute.dxil
b21b165b9ca974373b70c08573c38ce8457925dccc9e2b7d36a4f23a2dbba610  afeea48bbb9913ad.compute.views
de7447c3287fa43c0e9e31813ea7f7c619186d136fc0f6cfd69abcbf8752500d  b0f711280e298008.compute.dxil
eafd915b372154891e8a8972b04dd6ad5ade03ee151a2ce4d497f86f660d15cb  b0f711280e298008.compute.views
ee8235bac8ffa540313928b23fe373c9fdc2225ad6767073af8bc994cb8c0ce1  b1317a69b11072be.compute.dxil
843b3e8bf17ecefe03b2c924062e2ce6f591178dd87d1acf4bc9413b466802b9  b1e1f8b58b12a8bb.compute.dxil
75620c505692974a7fe088f78f4034db307c7ccb823477555afd0804a35258d6  b1e1f8b58b12a8bb.compute.views
70482204b2e7d9a5cb3fd79e5f58ec31a6c479a9c5e2d8a60c094627e056f74f  b1eb5db361c10621.compute.dxil
3be42f4036964a5cd30c5d9230bfc875323c7f0754be31963955231df18b0df6  b58eb3ca6ee46427.compute.dxil
ef51106a7e4d434224cbc6ca94d441c1a76a22c0bbd2acdf470e68788b80bc46  b58eb3ca6ee46427.compute.views
25fad1ab1456768fc2c18bc4e61ee03649a9c4b672d8fcb7abbf1783de2d88f9  b8f3f7979d6bbc50.compute.dxil
2fd9bd4d7a58b80838af3304737f12a5adb18c7232322408ad27868a4bfae676  b96880482a17f632.compute.dxil
27956a425722c1558879fc36b33493a3936a8941f30bbc03adf9cbf6ee109ebd  be1e7049f0bd75d0.compute.dxil
a7ba78180833b496085a59299d7b3cc6f94ac833f6e0676cba60761ab9b0f0a4  be1e7049f0bd75d0.compute.views
bd0cc11a67ca5e379890e8cddfe7328543b680ff9554b20180f8998a2566a2c0  be59cd593738e557.compute.dxil
a6f86a0caa0f06a5f343daaf510f43aaa47d851f916d8b4c769691174ccdc96a  be59cd593738e557.compute.views
405b814f14ea04a727d42d1bf57f7f8a2bd86ebf573b3c2bf45758b2c5805cb5  c07823591d4c66c0.compute.dxil
8789c1873ec8883a9be0c8d510f79c37eadb5e5a882ec5361b36b082511e04e6  c2d3fdeffa839418.compute.dxil
88de9a33971c12d67111e4393dc358d1195a679b488dc97f37f0bbd1c95dbfc3  c2d3fdeffa839418.compute.views
dc24a4bba3c202483fc2753fc00ffdaafe65b8f95b5f1a76afe3aa12badc02a3  c3f65a5eb6b8cbb3.pixel.dxil
3c5890bb1cd0fcee08211bf8da4ccb30eff90f8bf296588bb47ae43c5b9972f9  c4183d3cbee28e8e.compute.dxil
27956a425722c1558879fc36b33493a3936a8941f30bbc03adf9cbf6ee109ebd  c44697c4f620d86e.compute.dxil
a7ba78180833b496085a59299d7b3cc6f94ac833f6e0676cba60761ab9b0f0a4  c44697c4f620d86e.compute.views
7c9f1a8ab6bb4917084cd5576c46830df8729cba4e4ed305b624aac0743cceb3  ca91c1392fd098a4.compute.dxil
46791609a63699e676c3c0321528cfdd95d622ed2a736a83b06aac08afa58bde  ca91c1392fd098a4.compute.views
9769002ad14f7436cee667d8930ad2642d947b25cb34ce4d2a1df30d234ecaaf  caf96a3229145fa6.compute.dxil
090d63a6dcd101bfc55981abd0f462f12aa185a3f38498c21fdeae2e723f83c3  caf96a3229145fa6.compute.views
ba243058a6c4d6b6089d907252b9a36dece4fe0b92f0f396a715a9575be106fd  d3c330847c597f3c.compute.dxil
9f103971dbb5b1bb76dbf4e27103a393e36a8039e439bb2e90fb9495bea9717d  d50c03da6d935d87.compute.dxil
501409ad5b1e97399fdf86c1b163e9cfd5fd8c057c6bcae949a1ae6108e5b6ee  d50c03da6d935d87.compute.views
7c9f1a8ab6bb4917084cd5576c46830df8729cba4e4ed305b624aac0743cceb3  d5f6125b52723fc9.compute.dxil
fca72df707d143ab68051297672ab981236d9b47b4ecd957cb1e6ed585835d76  d5f6125b52723fc9.compute.views
a827029ca6f8d02de5772995a7e3700dc4053cee21ff5c8ae8a0b7b8116c21c9  d72397c79be4bd1a.compute.dxil
a40363b69dfaf47a6dc38a2aa930cf25cc5a171727a9ece8df4a0c69a347a7e4  dbdbf36298727135.compute.dxil
d2a68657eb4e9b034a15b8ee5a6249cd0091ae5d1397d9613e65cc39f8b919e8  dbdbf36298727135.compute.interface
8fc2be7d727c1305401f3636e2af3d63c8bbddba60f74ee2bd6022b780596d08  dbdbf36298727135.compute.views
8d6546187852f99874b7e4a0416eae2c608726e002443471658df3b4019e60c0  e4a9f58e3acfcf7b.compute.dxil
81db4f248b7f68385e31ab3e87098912eaf299f7d8d7201aeb279c0c01b92e48  e4a9f58e3acfcf7b.compute.interface
58bf2ea144050d057f2a7f6c78520e77d609faf4c3127653f4380a5bc7e95aa5  e8c962358d862e3f.compute.dxil
35c0ff6f8ec48a7eb8fa82281441a835a5da5e3095049ff4802b1bd0411a3c0f  e8c962358d862e3f.compute.views
f6b59ce81757ed564408728c0b44ec70558c9c95d13feff9944e6f8c59222c1e  e9c39e7efe3c508d.compute.dxil
c30c2ad58a1892e8745c9b3f8c02b47004a3c4ed7c2d766a2a948559c3a151b7  e9c39e7efe3c508d.compute.views
2b87107db60cf563e7187a483eefb7d761627f97006e88dc28304a82c062ba68  eae3498e6553afa8.compute.dxil
314d9424dc424045974061580182b53fa41487d674ff37d192e66fe2c9c38892  ecbdc68c0c21db6f.compute.dxil
213ce2daed189219d4f5a3b143db0521c515bdc5a4b93d84a8658a912d971a05  f0c91b4d2578f5bf.compute.cbvs
a05153ec4664ea219135db6cc2c1c12cb3b6d20056dd64c86865dd07cf71ef11  f0c91b4d2578f5bf.compute.dxil
c8b6ec191632cfbd71d9af936c598ad188aee49defd83695e8032b18fe970e7a  f0c91b4d2578f5bf.compute.srvs
ca9081bc46269143b3da59970dea61563e7bf9a0a59e3d0ddcb28be1d981d628  f0c91b4d2578f5bf.compute.tsrvs
8066f333027e7747c5b810ea9d7d1fad9492fb1ead76e86a56804ad6fc4e2e15  f0c91b4d2578f5bf.compute.tuavs
7e16e7de0e971190d7790b2e494bd0df6efe28aa537b6ee2bf0d587822a72083  f22a76fcb967ee59.compute.dxil
1565712af5fdb73179514b98d63cd0c099867ed5b3f7ba0074bb244fef00bc7f  f22a76fcb967ee59.compute.views
33fce96b0c054c9d1f43d0d3d04814a18ed43ac88250e75a38059279d0639133  f607780aa8e502d0.compute.dxil
9ced871622a18c9f3ea08c9330a322e39c6338052072515118bb25d2cbbc5022  f607780aa8e502d0.compute.views
29ad94593890c8afe97669626943eeb07f59826ede249d56146667b2446dd923  f656e96a62bb116b.compute.dxil
4b3bd30493f945082e3d939a41cbc48df9bb8498baca0d91b9f010b3fbe33645  f656e96a62bb116b.compute.views
7357a5d9a47e6cac913560451a0b63c9aaaa88b9caeab0f420ad92e5253cd625  f76abe011ea678b3.compute.dxil
26b560e741df596114dc81cf5b8374f3226443172b716a143579ac6824868618  f76abe011ea678b3.compute.views
b4019e2461185d53154074d2b7aaec26c194260e14a7051e979f67008f4bffa1  fb515ca95d694c18.compute.dxil
e25e31d21f0e1432138beb36c2fafd4605bbf469c2bfb2d85e0fae2eb1c5e25d  fb515ca95d694c18.compute.views
8f8c7ae9b8c26007cad4cd7ea9ff2737f7b79b86c25e232ad840804e6f0b54e9  ffd9788ba9fec033.compute.dxil
c0ef0cc6c2cfc7f986b51f9eb8686889e66981e27eb6959a2fd0b0cc732f6488  ffd9788ba9fec033.compute.views
b6c24a376807276cc34813b1553979ceb4e0f41c9370dbc07b6a45945fb0449e  nvidia-od/191ecaed66eea3b1.compute.dxil";
