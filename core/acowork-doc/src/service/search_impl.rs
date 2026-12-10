//! Concrete `SearchService` implementation — linear scan over the tree.

use async_trait::async_trait;
use tokio::fs;

use crate::error::Result;
use crate::service::search::SearchService;
use crate::store::library::LibraryStore;
use crate::types::{DocMeta, SearchHit, ROOT_DIR_ID};

pub struct LibrarySearchService {
    store: LibraryStore,
}

impl LibrarySearchService {
    pub fn new(store: LibraryStore) -> Self {
        Self { store }
    }
}

/// A body together with its lowercase copy.
///
/// Case-insensitive matching runs on the lowercase copy — that is Unicode's
/// own folding, and it is what the previous implementation matched on, so the
/// **result set does not change**. What changes is where the match is
/// *reported*: the two copies are not byte-aligned, because
///
/// - one char can fold into several (`İ` → `i` + U+0307), and
/// - `Σ` folds to `ς` only at the end of a word (`Final_Sigma`).
///
/// So a byte offset found in the lowercase copy says nothing about a byte
/// offset in the original. [`Folded::find`] translates it, and
/// [`Folded::find`] is the only place a match position is produced.
struct Folded {
    original: String,
    lower: String,
}

impl Folded {
    fn new(original: String) -> Self {
        let lower = original.to_lowercase();
        Self { original, lower }
    }

    /// Number of bytes the char `c` occupies in a lowercase copy.
    ///
    /// `str::to_lowercase` folds char by char, so the folded copy holds the
    /// same number of chars as the original — except that one char may fold
    /// into several. This is how much of the folded copy each original char
    /// accounts for.
    fn folded_len(c: char) -> usize {
        let mut n = 0;
        for fc in c.to_lowercase() {
            n += fc.len_utf8();
        }
        n
    }

    /// Byte offset in the original that holds the byte at `offset` of the
    /// lowercase copy.
    ///
    /// A folded offset that lands inside a multi-char fold (`İ`) maps to that
    /// char's **start** — the original char is atomic.
    fn unmap_start(&self, offset: usize) -> usize {
        let mut acc = 0usize;
        for (i, c) in self.original.char_indices() {
            let l = Self::folded_len(c);
            if offset < acc + l {
                return i;
            }
            acc += l;
        }
        self.original.len()
    }

    /// Byte offset in the original just past the byte at `offset` of the
    /// lowercase copy (an exclusive end).
    ///
    /// A folded end that lands inside a multi-char fold (`İ`) maps to that
    /// char's **end** — the original char is atomic.
    fn unmap_end(&self, offset: usize) -> usize {
        let mut acc = 0usize;
        for (i, c) in self.original.char_indices() {
            let l = Self::folded_len(c);
            if offset <= acc {
                return i;
            }
            if offset < acc + l {
                return i + c.len_utf8();
            }
            acc += l;
        }
        self.original.len()
    }

    /// The first case-insensitive match of `needle_lower` (a lowercased
    /// needle), as a byte range **in the original**.
    fn find(&self, needle_lower: &str) -> Option<(usize, usize)> {
        let pos = self.lower.find(needle_lower)?;
        Some((
            self.unmap_start(pos),
            self.unmap_end(pos + needle_lower.len()),
        ))
    }

    /// Number of non-overlapping case-insensitive occurrences.
    fn count(&self, needle_lower: &str) -> usize {
        self.lower.match_indices(needle_lower).count()
    }
}

/// Case-insensitive substring match.
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

/// Byte index of the char boundary `radius` chars **before** `idx`.
///
/// `idx` must be a char boundary. Never panics: the walk stops at the start
/// of the string.
fn floor_chars_back(s: &str, idx: usize, radius: usize) -> usize {
    if radius == 0 {
        return idx;
    }
    // `rev().nth(radius - 1)` is the char exactly `radius` chars before
    // `idx`; its own offset is the boundary we want.
    s[..idx]
        .char_indices()
        .rev()
        .nth(radius - 1)
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// Byte index of the char boundary `radius` chars **after** `idx`.
///
/// `idx` must be a char boundary. Never panics: the walk stops at the end of
/// the string.
fn ceil_chars_fwd(s: &str, idx: usize, radius: usize) -> usize {
    if radius == 0 {
        return idx;
    }
    // `nth(radius - 1)` is the char exactly `radius` chars after `idx`.
    s[idx..]
        .char_indices()
        .nth(radius - 1)
        .map(|(i, _)| idx + i)
        .unwrap_or(s.len())
}

/// Build a short snippet around the first match in `body`.
///
/// The window is measured in **chars**, and both ends are snapped to char
/// boundaries before slicing — a byte-wise `pos ± radius` lands inside a
/// multi-byte char in CJK text (the previous implementation panicked on
/// exactly that, taking the whole request down with it).
fn snippet(folded: &Folded, needle_lower: &str, radius: usize) -> String {
    let Some((m_start, m_end)) = folded.find(needle_lower) else {
        return String::new();
    };
    let body = &folded.original;
    let s = floor_chars_back(body, m_start, radius);
    let e = ceil_chars_fwd(body, m_end, radius);
    let mut out = body[s..e].to_string();
    if s > 0 {
        out.insert(0, '…');
    }
    if e < body.len() {
        out.push('…');
    }
    out
}

impl LibrarySearchService {
    /// Score a document: title match counts heavily, each body occurrence
    /// counts 1. Returns `None` when neither matches.
    async fn score(
        &self,
        dir_id: &str,
        meta: &DocMeta,
        needle_lower: &str,
    ) -> Result<Option<(i32, String)>> {
        let dir_path = self.store.dir_path(dir_id)?;
        let body_path = dir_path.join(meta.file_name());
        let mut score = 0;
        let mut snip = String::new();
        if contains_ci(&meta.name, needle_lower) {
            score += 10;
        }
        // Imported files have no searchable body: their name still matches,
        // their bytes are not UTF-8 text (reading them would fail the whole
        // search).
        if !meta.is_file() && body_path.exists() {
            let body = fs::read_to_string(&body_path).await?;
            let folded = Folded::new(body);
            if folded.lower.contains(needle_lower) {
                score += folded.count(needle_lower) as i32;
                if snip.is_empty() {
                    snip = snippet(&folded, needle_lower, 40);
                }
            }
        }
        if score == 0 {
            Ok(None)
        } else {
            Ok(Some((score, snip)))
        }
    }
}

#[async_trait]
impl SearchService for LibrarySearchService {
    async fn search(&self, keyword: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Ok(vec![]);
        }
        // The needle is folded once for the whole scan: every document body
        // is matched against this same lowercased form.
        let needle_lower = keyword.to_lowercase();
        let mut hits = Vec::new();
        let indexes = self.store.list_all_indexes().await?;
        for (idx_path, idx) in indexes {
            let dir_id = idx.dir_id.clone();
            let dir_rel = if dir_id == ROOT_DIR_ID {
                String::new()
            } else {
                // The dir_id *is* the folder name on disk, so the path is
                // relative to the library root already.
                dir_id.clone()
            };
            for meta in &idx.files {
                if meta.deleted {
                    continue;
                }
                if let Some((score, snip)) = self.score(&dir_id, meta, &needle_lower).await? {
                    let path = if dir_rel.is_empty() {
                        meta.file_name()
                    } else {
                        format!("{}/{}", dir_rel, meta.file_name())
                    };
                    hits.push(SearchHit {
                        doc_id: meta.doc_id.clone(),
                        name: meta.name.clone(),
                        path,
                        snippet: snip,
                        score,
                    });
                }
            }
            let _ = idx_path; // silence unused
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        hits.truncate(limit);
        Ok(hits)
    }
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use crate::service::document::{CreateDocumentInput, DocumentService};
    use crate::service::document_impl::LibraryDocumentService;
    use crate::service::directory::{CreateDirectoryInput, DirectoryService};
    use crate::service::directory_impl::LibraryDirectoryService;
    use tempfile::TempDir;

    async fn setup() -> (
        TempDir,
        Arc<LibraryDocumentService>,
        Arc<LibraryDirectoryService>,
        Arc<LibrarySearchService>,
    ) {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let root_store = || LibraryStore::new(tmp.path().to_path_buf());
        let docs = Arc::new(LibraryDocumentService::new(root_store()));
        let dirs = Arc::new(LibraryDirectoryService::new(root_store()));
        let search = Arc::new(LibrarySearchService::new(root_store()));
        (tmp, docs, dirs, search)
    }

    #[test]
    fn snippet_keeps_char_boundaries() {
        let s = "第一行你好世界 second line here";
        let folded = Folded::new(s.to_string());
        let snip = snippet(&folded, &"你好".to_lowercase(), 3);
        assert!(!snip.is_empty());
        // No panic means the slice stayed on a boundary.
        assert!(snip.contains("你"));
    }

    /// Regression: the snippet window used to be computed in **bytes**
    /// (`pos ± radius`), so in CJK text it landed inside a multi-byte char
    /// and panicked (`byte index 87 is not a char boundary`). The panic
    /// killed the request, not just the search.
    #[test]
    fn snippet_in_cjk_body_does_not_panic() {
        let body = "前缀。".repeat(40) + "关键词" + &"后缀。".repeat(40);
        let folded = Folded::new(body);
        let snip = snippet(&folded, &"关键词".to_lowercase(), 40);
        assert!(snip.contains("关键词"));
        // The window is 40 chars either side of the match, not 40 bytes.
        assert!(snip.chars().count() <= 40 * 2 + "关键词".chars().count() + 2);
    }

    /// Regression: case folding is not length-preserving (`İ` → `i̇`), so an
    /// offset taken from a folded copy does not address the original string.
    #[test]
    fn snippet_survives_case_fold_length_change() {
        let body = "İstanbul İstanbul İstanbul 关键内容".repeat(3);
        let folded = Folded::new(body);
        let snip = snippet(&folded, &"关键内容".to_lowercase(), 40);
        assert!(snip.contains("关键内容"));
    }

    #[test]
    fn folded_find_returns_original_coordinates() {
        let body = "abc İİİ def";
        let folded = Folded::new(body.to_string());
        let (s, e) = folded.find(&"def".to_lowercase()).expect("match");
        assert_eq!(&body[s..e], "def");
        // The needle folds to `i` + U+0307 — one char of the original.
        let (s, e) = folded.find(&"i̇".to_lowercase()).expect("match");
        assert_eq!(&body[s..e], "İ");
    }

    /// The folded copy and the original are not byte-aligned; the match range
    /// must still land on char boundaries of the **original**.
    #[test]
    fn folded_find_lands_on_original_char_boundaries() {
        for body in ["İİİ中文", "aİbİc", "ΣΣΣ", "İΣ混合İΣ"] {
            let folded = Folded::new(body.to_string());
            for needle in ["i", "σ", "ς", "中", "混合"] {
                let needle_lower = needle.to_lowercase();
                if let Some((s, e)) = folded.find(&needle_lower) {
                    assert!(body.is_char_boundary(s), "start not a boundary: {body:?}");
                    assert!(body.is_char_boundary(e), "end not a boundary: {body:?}");
                    assert!(s < e);
                }
            }
        }
    }

    /// The result set must not change: matching still runs on Unicode's own
    /// folding, so the Greek final sigma (`Σ` → `ς` at the end of a word) is
    /// matched exactly as before.
    #[test]
    fn folded_find_keeps_unicode_folding_semantics() {
        let folded = Folded::new("ΟΔΟΣ".to_string());
        // `ΟΔΟΣ`.to_lowercase() is `οδος` — the final sigma folds to ς.
        assert!(folded.lower.contains(&"οδος".to_lowercase()));
        assert!(folded.find(&"οδος".to_lowercase()).is_some());
        // A non-final sigma is σ, so it does not match the final-sigma form.
        let folded = Folded::new("οδοσ".to_string());
        assert!(folded.find(&"οδος".to_lowercase()).is_none());
    }

    #[test]
    fn folded_count_counts_non_overlapping_occurrences() {
        assert_eq!(Folded::new("aaa".into()).count(&"a".to_lowercase()), 3);
        assert_eq!(
            Folded::new("摘要摘要摘要".into()).count(&"摘要".to_lowercase()),
            3
        );
        assert_eq!(Folded::new("abc".into()).count(&"z".to_lowercase()), 0);
    }

    #[test]
    fn contains_ci_handles_unicode_and_case() {
        assert!(contains_ci("Hello World", &"world".to_lowercase()));
        assert!(contains_ci("RustDoc", &"rustdoc".to_lowercase()));
        assert!(contains_ci("产品方案", &"方案".to_lowercase()));
        assert!(!contains_ci("hello", &"bye".to_lowercase()));
    }

    #[tokio::test]
    async fn search_finds_title_and_content_matches() {
        let (_tmp, docs, dirs, search) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "项目A".into(),
                creator: None,
            
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        // Title hit (score 10) + body hit.
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "PRD-方案".into(),
            content: "这里包含路由方案细节与评审".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        // Body-only hit.
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "会议纪要".into(),
            content: "讨论了部署方案".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        // No match.
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "无关".into(),
            content: "今天天气不错".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let hits = search.search("方案", 10).await.unwrap();
        assert_eq!(hits.len(), 2);
        // Title hit ranks first.
        assert_eq!(hits[0].name, "PRD-方案");
        assert_eq!(hits[1].name, "会议纪要");
        assert!(!hits[0].path.is_empty());
    }

    /// Regression (end-to-end): a CJK body used to panic while the snippet
    /// window was cut, so **every** search that matched a Chinese document
    /// died with `byte index … is not a char boundary` — the MCP caller saw
    /// a dropped connection, not a search error.
    #[tokio::test]
    async fn search_over_cjk_body_returns_hits_without_panicking() {
        let (_tmp, docs, _dirs, search) = setup().await;
        docs.create(CreateDocumentInput {
            parent_dir_id: ROOT_DIR_ID.into(),
            title: "上下文分支".into(),
            content: "归一化上下文管理的稳定实现。".repeat(40),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let hits = search.search("归一化", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("归一化"));
    }

    #[tokio::test]
    async fn search_respects_limit_and_empty_keyword() {
        let (_tmp, docs, _dirs, search) = setup().await;
        for i in 0..5 {
            docs.create(CreateDocumentInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                title: format!("shared-{i}"),
                content: "公共内容 keyword".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        }
        let hits = search.search("keyword", 2).await.unwrap();
        assert_eq!(hits.len(), 2);
        let none = search.search("", 5).await.unwrap();
        assert!(none.is_empty());
    }
}
