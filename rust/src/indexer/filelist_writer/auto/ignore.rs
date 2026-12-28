//! A portable snapshot of the effective rules, without the source path,
//! loading errors, probe results or process-local compiled matchers.
use super::{hash, IgnoreFilter};
use crate::ignore_list::{IgnoreRules, Patterns};
use crate::query::CompiledIgnoreTerms;
use anyhow::{ensure, Context, Result};
use lz4_flex::block::{compress, decompress_into};
use std::fmt::Write;

const MAX_BYTES: usize = 64 * 1024;
const MAX_PATTERNS: usize = 4096;
const TOO_LARGE: &str =
    "Ignore List is too large for FileList settings. Reduce the rules and retry.";
const INVALID: &str = "Invalid FileList IgnoreRules. Recreate the list with the intended rules.";

pub(super) fn encode(rules: Option<&IgnoreRules>, ignore_case: bool) -> Result<String> {
    let Some(rules) = rules.filter(|rules| !rules.is_empty()) else {
        return Ok(String::new());
    };
    ensure!(
        !rules.unavailable,
        "Refresh the Ignore List before creating this FileList"
    );
    let patterns = rules
        .patterns
        .as_deref()
        .map(Patterns::lines)
        .unwrap_or_default();
    ensure!(
        rules.legacy.len() + patterns.len() <= MAX_PATTERNS
            && rules.legacy.iter().map(String::len).sum::<usize>() <= MAX_BYTES,
        TOO_LARGE
    );
    let data = serde_json::to_vec(&(ignore_case, &rules.legacy, patterns))?;
    ensure!(data.len() <= MAX_BYTES, TOO_LARGE);
    pack(&data)
}

fn pack(data: &[u8]) -> Result<String> {
    let compressed = compress(data);
    ensure!(compressed.len() * 2 <= 4096, TOO_LARGE);
    let mut payload = String::with_capacity(compressed.len() * 2);
    for byte in compressed {
        write!(payload, "{byte:02x}")?;
    }
    Ok(format!("1.{}.{payload}", hash(payload.as_bytes())))
}

// Keep cache and hierarchy header probes cheap. Only a worker that needs
// the matcher decompresses the rules and compiles the pattern sets.
pub(super) fn valid(value: &str) -> bool {
    value
        .strip_prefix("1.")
        .and_then(|s| s.split_once('.'))
        .is_some_and(|(checksum, payload)| {
            !payload.is_empty()
                && payload.len() % 2 == 0
                && payload.bytes().all(|b| b.is_ascii_hexdigit())
                && checksum == hash(payload.as_bytes())
        })
}

pub(super) fn decode(value: Option<&str>) -> Result<Option<IgnoreFilter>> {
    let Some(value) = value else { return Ok(None) };
    // Policy::parse accepts only checksummed, even-length ASCII hex.
    let (_, payload) = value.rsplit_once('.').context(INVALID)?;
    let compressed = (0..payload.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&payload[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .context(INVALID)?;
    let mut data = vec![0; MAX_BYTES];
    let len = decompress_into(&compressed, &mut data).context(INVALID)?;
    let (ignore_case, legacy, patterns): (bool, Vec<String>, Vec<(String, bool)>) =
        serde_json::from_slice(&data[..len]).context(INVALID)?;
    ensure!(
        (1..=MAX_PATTERNS).contains(&(legacy.len() + patterns.len())),
        INVALID
    );
    let mut rules = IgnoreRules::from(legacy);
    rules.patterns = Patterns::compile(&patterns).context(INVALID)?;
    Ok(Some((
        CompiledIgnoreTerms::from_rules(&rules, ignore_case),
        ignore_case,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_238_creation_ignore_rules_omit_local_metadata() -> Result<()> {
        let mut rules = IgnoreRules::from(vec!["skip".into()]);
        let saved = encode(Some(&rules), true)?;
        rules.root = Some("private-folder".into());
        rules.error = Some("local loading details".into());
        assert_eq!(encode(Some(&rules), true)?, saved);
        assert_ne!(encode(Some(&rules), false)?, saved);
        rules.unavailable = true;
        assert!(encode(Some(&rules), true).is_err());
        Ok(())
    }

    #[test]
    fn tc_238_creation_ignore_rules_bound_untrusted_expansion() -> Result<()> {
        for terms in [
            vec!["x".to_owned(); MAX_PATTERNS + 1],
            vec!["x".repeat(MAX_BYTES)],
        ] {
            let data = serde_json::to_vec(&(false, terms, Vec::<(String, bool)>::new()))?;
            let encoded = pack(&data)?;
            assert!(valid(&encoded));
            assert!(decode(Some(&encoded)).is_err());
        }
        Ok(())
    }
}
