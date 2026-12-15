use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

pub const EXPECTED_EXE_SHA256: &str = "c8b426bd45272162e01a968ed720c56ed3a7c78fd341d0626f594fb40f57ee04";
const GAME_VERSION_FILE: &str = "gamedata/configs/text/eng/_game_version.xml";
const SKIPPED_BASE_DIRS: [&str; 8] = [
    "mods",
    "profiles",
    "downloads",
    "logs",
    "overwrite",
    "appdata",
    "crashDumps",
    "webcache",
];
const MAX_DEPTH: usize = 16;
const MAX_EXAMPLES: usize = 3;
const MAX_GROUPS: usize = 40;
const BASE_OWNER: &str = "game base (stand folder)";

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

struct Sha256 {
    state: [u32; 8],
    buffer: Vec<u8>,
    length: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: H0,
            buffer: Vec::with_capacity(64),
            length: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length += data.len() as u64;
        if !self.buffer.is_empty() {
            let take = (64 - self.buffer.len()).min(data.len());
            self.buffer.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buffer.len() == 64 {
                let block = std::mem::take(&mut self.buffer);
                compress(&mut self.state, &block);
            }
        }
        while data.len() >= 64 {
            compress(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        self.buffer.extend_from_slice(data);
    }

    fn finish(mut self) -> String {
        let bit_length = self.length.wrapping_mul(8);
        self.buffer.push(0x80);
        while self.buffer.len() % 64 != 56 {
            self.buffer.push(0);
        }
        self.buffer.extend_from_slice(&bit_length.to_be_bytes());
        let blocks = std::mem::take(&mut self.buffer);
        for block in blocks.chunks(64) {
            compress(&mut self.state, block);
        }
        self.state.iter().map(|word| format!("{word:08x}")).collect()
    }
}

fn compress(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (i, word) in w.iter_mut().take(16).enumerate() {
        *word = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let mut h = *state;
    for i in 0..64 {
        let s1 = h[4].rotate_right(6) ^ h[4].rotate_right(11) ^ h[4].rotate_right(25);
        let ch = (h[4] & h[5]) ^ (!h[4] & h[6]);
        let t1 = h[7]
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = h[0].rotate_right(2) ^ h[0].rotate_right(13) ^ h[0].rotate_right(22);
        let maj = (h[0] & h[1]) ^ (h[0] & h[2]) ^ (h[1] & h[2]);
        let t2 = s0.wrapping_add(maj);
        h[7] = h[6];
        h[6] = h[5];
        h[5] = h[4];
        h[4] = h[3].wrapping_add(t1);
        h[3] = h[2];
        h[2] = h[1];
        h[1] = h[0];
        h[0] = t1.wrapping_add(t2);
    }
    for (slot, value) in state.iter_mut().zip(h.iter()) {
        *slot = slot.wrapping_add(*value);
    }
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finish())
}

fn relative_key(base: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(base).ok()?;
    let parts: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\\"))
    }
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn add_tree(base: &Path, dir: &Path, owner: &str, owners: &mut HashMap<String, String>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if path.is_dir() {
            if !is_symlink(&path) {
                add_tree(base, &path, owner, owners, depth + 1);
            }
        } else if path.is_file() {
            if let Some(key) = relative_key(base, &path) {
                owners.entry(key).or_insert_with(|| owner.to_string());
            }
        }
    }
}

fn build_owners(stand: &Path, modlist_text: &str) -> HashMap<String, String> {
    let mut owners = HashMap::new();
    let overwrite = stand.join("overwrite");
    if overwrite.is_dir() {
        add_tree(&overwrite, &overwrite, "overwrite", &mut owners, 0);
    }
    for line in modlist_text.lines() {
        let Some(name) = line.trim_end().strip_prefix('+') else {
            continue;
        };
        if name.trim().is_empty() || name.ends_with("_separator") {
            continue;
        }
        let dir = stand.join("mods").join(name);
        if dir.is_dir() {
            add_tree(&dir, &dir, name, &mut owners, 0);
        }
    }
    if let Ok(entries) = fs::read_dir(stand) {
        for entry in entries.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if SKIPPED_BASE_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip)) {
                    continue;
                }
                add_tree(stand, &path, BASE_OWNER, &mut owners, 0);
            } else if path.is_file() {
                if let Some(key) = relative_key(stand, &path) {
                    owners.entry(key).or_insert_with(|| BASE_OWNER.to_string());
                }
            }
        }
    }
    owners
}

#[derive(Default, Debug)]
pub struct HostDiff {
    pub missing: Vec<String>,
    pub extra: Vec<String>,
    pub different: Vec<String>,
}

pub fn parse_host_log(text: &str) -> HostDiff {
    let mut diff = HostDiff::default();
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("missing here:") {
            diff.missing.push(rest.trim().to_lowercase());
        } else if let Some(rest) = line.strip_prefix("extra here:") {
            diff.extra.push(rest.trim().to_lowercase());
        } else if let Some(rest) = line.strip_prefix("different:") {
            diff.different.push(rest.trim().to_lowercase());
        }
    }
    diff
}

fn exe_lines(stand: &Path) -> Vec<String> {
    let exe = stand.join("bin").join("AnomalyCoopDX11AVX.exe");
    if !exe.is_file() {
        return vec!["[-] AnomalyCoopDX11AVX.exe not found in the stand's bin folder".to_string()];
    }
    match sha256_file(&exe) {
        Ok(hash) if hash == EXPECTED_EXE_SHA256 => {
            vec![format!("[*] Engine exe matches release 0.73.0 ({hash})")]
        }
        Ok(hash) => vec![format!(
            "[-] Engine exe differs from release 0.73.0: yours {hash}, expected {EXPECTED_EXE_SHA256}"
        )],
        Err(error) => vec![format!("[!] Cannot hash the engine exe: {error}")],
    }
}

fn version_lines(stand: &Path) -> Vec<String> {
    let file = stand.join(GAME_VERSION_FILE.replace('/', std::path::MAIN_SEPARATOR_STR));
    let Ok(text) = fs::read_to_string(&file) else {
        return vec!["[-] _game_version.xml not found in the stand".to_string()];
    };
    let hash = sha256_file(&file).unwrap_or_else(|_| "unknown".to_string());
    let content: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown: String = content.chars().take(200).collect();
    vec![format!("[*] _game_version.xml sha256 {hash}: {shown}")]
}

fn push_group(out: &mut Vec<String>, title: &str, items: &[(String, String)]) {
    if items.is_empty() {
        return;
    }
    let mut by_owner: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (owner, path) in items {
        by_owner.entry(owner.as_str()).or_default().push(path.as_str());
    }
    let mut groups: Vec<(&str, Vec<&str>)> = by_owner.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    out.push(format!(
        "[-] {title}: {} file(s) in {} source(s)",
        items.len(),
        groups.len()
    ));
    for (owner, paths) in groups.iter().take(MAX_GROUPS) {
        out.push(format!("    {owner}: {}", paths.len()));
        for path in paths.iter().take(MAX_EXAMPLES) {
            out.push(format!("        {path}"));
        }
    }
    if groups.len() > MAX_GROUPS {
        out.push(format!("    ... and {} more source(s)", groups.len() - MAX_GROUPS));
    }
}

fn group_lines(host: &HostDiff, owners: &HashMap<String, String>) -> Vec<String> {
    let owner_of = |path: &str| -> String {
        owners
            .get(path)
            .cloned()
            .unwrap_or_else(|| "not provided by any enabled mod".to_string())
    };
    let missing_set: HashSet<&str> = host.missing.iter().map(String::as_str).collect();

    let mut misplaced: Vec<(String, String)> = Vec::new();
    let mut misplaced_paths: HashSet<String> = HashSet::new();
    for path in &host.extra {
        if missing_set.contains(format!("gamedata\\{path}").as_str()) {
            misplaced.push((owner_of(path), path.clone()));
            misplaced_paths.insert(path.clone());
        }
    }

    let extra: Vec<(String, String)> = host
        .extra
        .iter()
        .filter(|path| !misplaced_paths.contains(*path))
        .map(|path| (owner_of(path), path.clone()))
        .collect();
    let different: Vec<(String, String)> = host
        .different
        .iter()
        .map(|path| (owner_of(path), path.clone()))
        .collect();

    let mut out = vec![format!(
        "[*] Host differences: {} missing, {} extra, {} different",
        host.missing.len(),
        host.extra.len(),
        host.different.len()
    )];
    push_group(
        &mut out,
        "Placed at the mod root instead of gamedata\\ (the mod owning them must be fixed)",
        &misplaced,
    );
    push_group(&mut out, "Extra files by source (disable or fix these mods)", &extra);
    push_group(
        &mut out,
        "Different content by source (reinstall these mods from the same archive)",
        &different,
    );

    let missing_plain: Vec<(String, String)> = host
        .missing
        .iter()
        .filter(|path| match path.strip_prefix("gamedata\\") {
            Some(rest) => !misplaced_paths.contains(rest),
            None => true,
        })
        .map(|path| ("missing here".to_string(), path.clone()))
        .collect();
    push_group(
        &mut out,
        "Files the host has that no enabled mod provides (install or enable the mod that adds them)",
        &missing_plain,
    );
    out
}

pub fn report(stand: &Path, modlist: &Path, host_log: &str) -> Vec<String> {
    let mut lines = exe_lines(stand);
    lines.extend(version_lines(stand));
    if host_log.trim().is_empty() {
        lines.push(
            "[*] Paste the host's mismatch log into the second box to group the differences by mod"
                .to_string(),
        );
        return lines;
    }
    let host = parse_host_log(host_log);
    if host.missing.is_empty() && host.extra.is_empty() && host.different.is_empty() {
        lines.push(
            "[-] The pasted log has no 'missing here', 'extra here' or 'different' lines".to_string(),
        );
        return lines;
    }
    let modlist_text = fs::read_to_string(modlist).unwrap_or_default();
    let owners = build_owners(stand, &modlist_text);
    lines.extend(group_lines(&host, &owners));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        let mut empty = Sha256::new();
        empty.update(b"");
        assert_eq!(empty.finish(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(abc.finish(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let mut long = Sha256::new();
        long.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(long.finish(), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn sha256_chunked_matches_whole() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let mut whole = Sha256::new();
        whole.update(&data);
        let mut parts = Sha256::new();
        for chunk in data.chunks(37) {
            parts.update(chunk);
        }
        assert_eq!(whole.finish(), parts.finish());
    }

    #[test]
    fn parses_host_log_lines() {
        let text = "[coop] x\n  missing here: gamedata\\a.ltx\n  extra here:   db\\b.db0\n  different:    gamedata\\c.script\n";
        let diff = parse_host_log(text);
        assert_eq!(diff.missing, vec!["gamedata\\a.ltx".to_string()]);
        assert_eq!(diff.extra, vec!["db\\b.db0".to_string()]);
        assert_eq!(diff.different, vec!["gamedata\\c.script".to_string()]);
    }
}
