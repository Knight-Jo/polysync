#[derive(Debug, Clone, PartialEq)]
struct Pattern {
    raw: String,
    negated: bool,
}

impl Pattern {
    fn new(raw: String) -> Self {
        let negated = raw.starts_with('!');
        let raw = if negated { raw[1..].to_string() } else { raw };
        Pattern { raw, negated }
    }

    fn matches_path(&self, path: &str) -> bool {
        glob_match(&self.raw, path)
    }
}

// ── IgnorePatterns ──

#[derive(Debug, Clone, Default)]
pub struct IgnorePatterns {
    patterns: Vec<Pattern>,
}

impl IgnorePatterns {
    /// Parse `.stignore` content. Lines can be `#` comments, `//` end-of-line
    /// comments, `!` negations, or globs. Blank lines are skipped.
    pub fn parse(content: &str) -> Self {
        let mut patterns = Vec::new();
        for line in content.lines() {
            let line = match line.find("//") {
                Some(pos) => &line[..pos],
                None => line,
            };
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            patterns.push(Pattern::new(line.to_string()));
        }
        IgnorePatterns { patterns }
    }

    /// Return `true` if `path` should be ignored. Later patterns override
    /// earlier ones; negation (`!`) removes from the ignored set.
    pub fn is_ignored(&self, path: &str) -> bool {
        let mut ignored = false;
        for p in &self.patterns {
            if p.matches_path(path) {
                ignored = !p.negated;
            }
        }
        ignored
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }
}

// ── Glob matcher ──

/// Match a glob pattern against a path. Supports `*`, `**`, `?`.
fn glob_match(pattern: &str, path: &str) -> bool {
    glob_match_rec(pattern.as_bytes(), path.as_bytes())
}

fn glob_match_rec(pat: &[u8], text: &[u8]) -> bool {
    if pat.is_empty() {
        return text.is_empty();
    }

    match pat[0] {
        b'*' => {
            // Check for ** (cross-directory wildcard)
            if pat.len() > 1 && pat[1] == b'*' {
                if pat.len() == 2 {
                    return true; // trailing ** matches everything
                }
                // **: try matching at each suffix position
                return (0..=text.len()).any(|i| glob_match_rec(&pat[2..], &text[i..]));
            }
            // Single *: match anything except /
            if pat.len() == 1 {
                return !text.contains(&b'/');
            }
            // Try matching * against increasingly long prefixes, but stop at /
            for i in 0..=text.len() {
                if i > 0 && text[i - 1] == b'/' {
                    break;
                }
                if glob_match_rec(&pat[1..], &text[i..]) {
                    return true;
                }
            }
            false
        }
        b'?' => {
            if text.is_empty() || text[0] == b'/' {
                return false;
            }
            glob_match_rec(&pat[1..], &text[1..])
        }
        ch => {
            if text.is_empty() || text[0] != ch {
                return false;
            }
            glob_match_rec(&pat[1..], &text[1..])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Glob matching ──

    #[test]
    fn star_matches_in_directory() {
        assert!(glob_match("*.txt", "readme.txt"));
        assert!(!glob_match("*.txt", "dir/readme.md"));
    }

    #[test]
    fn double_star_matches_across_dirs() {
        assert!(glob_match("**/*.txt", "a/b/c/file.txt"));
        assert!(glob_match("**", "a/b/c"));
    }

    #[test]
    fn question_matches_single_char() {
        assert!(glob_match("file?.txt", "file1.txt"));
        assert!(!glob_match("file?.txt", "file.txt"));
    }

    #[test]
    fn star_does_not_cross_slash() {
        assert!(!glob_match("*.txt", "sub/file.txt"));
    }

    #[test]
    fn exact_match() {
        assert!(glob_match("hello.txt", "hello.txt"));
        assert!(!glob_match("hello.txt", "world.txt"));
    }

    // ── 6.1: Parse ──

    #[test]
    fn parses_simple_patterns() {
        let content = "*.tmp\n*.log\n";
        let ip = IgnorePatterns::parse(content);
        assert!(ip.is_ignored("build.tmp"));
        assert!(ip.is_ignored("app.log"));
        assert!(!ip.is_ignored("main.rs"));
    }

    #[test]
    fn strips_comment_lines() {
        let content = "# This is a comment\n*.swp\n";
        let ip = IgnorePatterns::parse(content);
        assert_eq!(ip.patterns.len(), 1);
        assert_eq!(ip.patterns[0].raw, "*.swp");
    }

    #[test]
    fn strips_end_of_line_comments() {
        let content = "*.tmp  // temporary files\n";
        let ip = IgnorePatterns::parse(content);
        assert_eq!(ip.patterns[0].raw, "*.tmp");
    }

    #[test]
    fn skips_blank_lines() {
        let content = "\n\n*.o\n\n";
        let ip = IgnorePatterns::parse(content);
        assert_eq!(ip.patterns.len(), 1);
    }

    #[test]
    fn parses_negation() {
        let content = "*.tmp\n!important.tmp\n";
        let ip = IgnorePatterns::parse(content);
        assert!(ip.is_ignored("build.tmp"));
        assert!(!ip.is_ignored("important.tmp"));
    }

    // ── 6.2: Matching ──

    #[test]
    fn negation_overrides_previous() {
        let ip = IgnorePatterns::parse("*.tmp\n!keep.tmp\n");
        assert!(ip.is_ignored("a.tmp"));
        assert!(!ip.is_ignored("keep.tmp"));
    }

    #[test]
    fn later_pattern_overrides_earlier() {
        let ip = IgnorePatterns::parse("!keep.tmp\n*.tmp\n");
        assert!(ip.is_ignored("keep.tmp"));
    }

    #[test]
    fn double_star_patterns() {
        let ip = IgnorePatterns::parse("node_modules/**\n");
        assert!(ip.is_ignored("node_modules/foo/index.js"));
    }

    #[test]
    fn empty_patterns_ignore_nothing() {
        let ip = IgnorePatterns::default();
        assert!(!ip.is_ignored("anything.txt"));
        assert!(ip.is_empty());
    }
}
