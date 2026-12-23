//! Concrete `SearchService` implementation — linear scan + optional vector.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::fs;

use crate::error::Result;
use crate::service::grep::{grep, GrepQuery};
use crate::service::search::{SearchMode, SearchQuery, SearchService};
use crate::service::vector_index::{scope_tags, VectorIndex};
use crate::store::library::LibraryStore;
use crate::types::{DocMeta, LibraryIndex, SearchHit, ROOT_DIR_ID};

pub struct LibrarySearchService {
    store: LibraryStore,
    vectors: Option<Arc<VectorIndex>>,
}

impl LibrarySearchService {
    pub fn new(store: LibraryStore) -> Self {
        Self {
            store,
            vectors: None,
        }
    }

    pub fn with_vectors(mut self, vectors: Arc<VectorIndex>) -> Self {
        self.vectors = Some(vectors);
        self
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

    fn folded_len(c: char) -> usize {
        let mut n = 0;
        for fc in c.to_lowercase() {
            n += fc.len_utf8();
        }
        n
    }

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

    fn find(&self, needle_lower: &str) -> Option<(usize, usize)> {
        let pos = self.lower.find(needle_lower)?;
        Some((
            self.unmap_start(pos),
            self.unmap_end(pos + needle_lower.len()),
        ))
    }

    fn count(&self, needle_lower: &str) -> usize {
        self.lower.match_indices(needle_lower).count()
    }
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

fn contains_cs(haystack: &str, needle: &str) -> bool {
    haystack.contains(needle)
}

fn title_matches(name: &str, needle: &str, case_sensitive: bool, whole_word: bool) -> bool {
    if needle.is_empty() {
        return false;
    }
    if whole_word {
        // Whole-word on a title: treat the whole name as one token boundary
        // check via substring with word-ish edges (space / start / end).
        let hay = if case_sensitive {
            name.to_string()
        } else {
            name.to_lowercase()
        };
        let n = if case_sensitive {
            needle.to_string()
        } else {
            needle.to_lowercase()
        };
        return whole_word_contains(&hay, &n);
    }
    if case_sensitive {
        contains_cs(name, needle)
    } else {
        contains_ci(name, &needle.to_lowercase())
    }
}

fn whole_word_contains(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let abs = start + rel;
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric() || c == '_')
                .unwrap_or(false);
        let end = abs + needle.len();
        let after_ok = end >= haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .map(|c| c.is_alphanumeric() || c == '_')
                .unwrap_or(false);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
        if start >= haystack.len() {
            break;
        }
    }
    false
}

fn floor_chars_back(s: &str, idx: usize, radius: usize) -> usize {
    if radius == 0 {
        return idx;
    }
    s[..idx]
        .char_indices()
        .rev()
        .nth(radius - 1)
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn ceil_chars_fwd(s: &str, idx: usize, radius: usize) -> usize {
    if radius == 0 {
        return idx;
    }
    s[idx..]
        .char_indices()
        .nth(radius - 1)
        .map(|(i, _)| idx + i)
        .unwrap_or(s.len())
}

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

/// Walk `parent` links: does `dir_id` sit under `library_id`?
fn under_library(
    by_id: &HashMap<String, LibraryIndex>,
    dir_id: &str,
    library_id: &str,
) -> bool {
    if dir_id == library_id {
        return true;
    }
    let mut current = dir_id;
    for _ in 0..64 {
        let Some(idx) = by_id.get(current) else {
            return false;
        };
        match idx.parent.as_deref() {
            Some(p) if p == library_id => return true,
            Some(p) if p == ROOT_DIR_ID => return false,
            Some(p) => current = p,
            None => return false,
        }
    }
    false
}

fn hit_path(dir_id: &str, meta: &DocMeta) -> String {
    if dir_id == ROOT_DIR_ID {
        meta.file_name()
    } else {
        format!("{}/{}", dir_id, meta.file_name())
    }
}

impl LibrarySearchService {
    /// Score a document for `Both` mode: title + body, one hit per doc.
    async fn score_both(
        &self,
        dir_id: &str,
        meta: &DocMeta,
        needle: &str,
        case_sensitive: bool,
    ) -> Result<Option<(i32, String, Option<usize>, Option<String>)>> {
        let dir_path = self.store.dir_path(dir_id)?;
        let body_path = dir_path.join(meta.file_name());
        let mut score = 0;
        let mut snip = String::new();
        let mut line = None;
        let mut match_text = None;
        let needle_lower = needle.to_lowercase();
        if title_matches(&meta.name, needle, case_sensitive, false) {
            score += 10;
        }
        if !meta.is_file() && body_path.exists() {
            let body = fs::read_to_string(&body_path).await?;
            if case_sensitive {
                if body.contains(needle) {
                    score += body.matches(needle).count() as i32;
                    let gq = GrepQuery {
                        pattern: needle.to_string(),
                        regex: false,
                        ignore_case: false,
                        context: 0,
                    };
                    if let Ok(out) = grep(&body, &gq, 0, 1)
                        && let Some(h) = out.hits.first()
                    {
                        line = Some(h.line);
                        match_text = Some(h.text.clone());
                        snip = h.text.clone();
                    }
                }
            } else {
                let folded = Folded::new(body);
                if folded.lower.contains(&needle_lower) {
                    score += folded.count(&needle_lower) as i32;
                    if snip.is_empty() {
                        snip = snippet(&folded, &needle_lower, 40);
                    }
                    let gq = GrepQuery {
                        pattern: needle.to_string(),
                        regex: false,
                        ignore_case: true,
                        context: 0,
                    };
                    if let Ok(out) = grep(&folded.original, &gq, 0, 1)
                        && let Some(h) = out.hits.first()
                    {
                        line = Some(h.line);
                        match_text = Some(h.text.clone());
                    }
                }
            }
        }
        if score == 0 {
            Ok(None)
        } else {
            Ok(Some((score, snip, line, match_text)))
        }
    }

    async fn search_keyword(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let keyword = query.keyword.trim();
        if keyword.is_empty() {
            return Ok(vec![]);
        }
        let indexes = self.store.list_all_indexes().await?;
        let by_id: HashMap<String, LibraryIndex> = indexes
            .iter()
            .map(|(_, idx)| (idx.dir_id.clone(), idx.clone()))
            .collect();

        let mut hits = Vec::new();
        for (_idx_path, idx) in &indexes {
            let dir_id = idx.dir_id.as_str();
            if let Some(lib) = query.library_id.as_deref()
                && !under_library(&by_id, dir_id, lib)
            {
                continue;
            }
            // The shelf root itself is not a search target for library-scoped
            // queries (libraries are root children).
            if dir_id == ROOT_DIR_ID && query.library_id.is_some() {
                continue;
            }

            for meta in &idx.files {
                if meta.deleted {
                    continue;
                }
                let path = hit_path(dir_id, meta);

                match query.mode {
                    SearchMode::Title => {
                        if !title_matches(
                            &meta.name,
                            keyword,
                            query.case_sensitive,
                            query.whole_word,
                        ) {
                            continue;
                        }
                        hits.push(SearchHit {
                            doc_id: meta.doc_id.clone(),
                            name: meta.name.clone(),
                            path,
                            snippet: String::new(),
                            score: 10,
                            line: None,
                            match_text: None,
                            match_kind: Some("title".into()),
                        });
                    }
                    SearchMode::Content => {
                        if meta.is_file() {
                            continue;
                        }
                        let body_path = self.store.dir_path(dir_id)?.join(meta.file_name());
                        if !body_path.exists() {
                            continue;
                        }
                        let body = fs::read_to_string(&body_path).await?;
                        let pattern = if query.whole_word {
                            // Word-boundary regex around an escaped literal.
                            format!(r"\b{}\b", regex::escape(keyword))
                        } else {
                            keyword.to_string()
                        };
                        let gq = GrepQuery {
                            pattern,
                            regex: query.whole_word,
                            ignore_case: !query.case_sensitive,
                            context: 0,
                        };
                        let remaining = query.limit.saturating_sub(hits.len());
                        if remaining == 0 {
                            break;
                        }
                        let Ok(out) = grep(&body, &gq, 0, remaining) else {
                            continue;
                        };
                        for h in out.hits {
                            hits.push(SearchHit {
                                doc_id: meta.doc_id.clone(),
                                name: meta.name.clone(),
                                path: path.clone(),
                                snippet: h.text.clone(),
                                score: h.matches_on_line as i32,
                                line: Some(h.line),
                                match_text: Some(h.text),
                                match_kind: Some("content".into()),
                            });
                        }
                    }
                    SearchMode::Both => {
                        if let Some((score, snip, line, match_text)) = self
                            .score_both(dir_id, meta, keyword, query.case_sensitive)
                            .await?
                        {
                            let kind = if line.is_some() {
                                "content"
                            } else {
                                "title"
                            };
                            hits.push(SearchHit {
                                doc_id: meta.doc_id.clone(),
                                name: meta.name.clone(),
                                path,
                                snippet: snip,
                                score,
                                line,
                                match_text,
                                match_kind: Some(kind.into()),
                            });
                        }
                    }
                    SearchMode::Vector => unreachable!("vector handled above"),
                }
                if hits.len() >= query.limit * 4 && query.mode != SearchMode::Content {
                    // Soft cap before sort for Both/Title; Content already caps.
                    break;
                }
            }
            if hits.len() >= query.limit && query.mode == SearchMode::Content {
                break;
            }
        }

        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        hits.truncate(query.limit);
        Ok(hits)
    }

    /// Lexical fallback used when vector corpus/embed is unavailable
    /// (memory-style degrade: never block search on indexing).
    async fn search_keyword_as_content(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let mut q = query.clone();
        q.mode = SearchMode::Content;
        self.search_keyword(&q).await
    }

    async fn search_vector(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let keyword = query.keyword.trim();
        if keyword.is_empty() {
            return Ok(vec![]);
        }
        let Some(vectors) = &self.vectors else {
            return self.search_keyword_as_content(query).await;
        };
        // Read-only: indexing is background-only. Empty corpus → content.
        let tags = scope_tags(&self.store, query.library_id.as_deref()).await?;
        if vectors.chunk_count(&tags) == 0 {
            return self.search_keyword_as_content(query).await;
        }
        let ranked = match vectors.search(keyword, &tags, query.limit).await {
            Ok(r) if !r.is_empty() => r,
            Ok(_) => return self.search_keyword_as_content(query).await,
            Err(e) => {
                tracing::warn!(error = %e, "doc vector search failed; degrading to content");
                return self.search_keyword_as_content(query).await;
            }
        };

        let indexes = self.store.list_all_indexes().await?;
        let mut by_doc: HashMap<String, (String, DocMeta)> = HashMap::new();
        for (_, idx) in &indexes {
            for meta in &idx.files {
                if !meta.deleted {
                    by_doc.insert(meta.doc_id.clone(), (idx.dir_id.clone(), meta.clone()));
                }
            }
        }

        let mut hits = Vec::with_capacity(ranked.len());
        for r in ranked {
            let Some((dir_id, meta)) = by_doc.get(&r.doc_id) else {
                continue;
            };
            hits.push(SearchHit {
                doc_id: r.doc_id,
                name: meta.name.clone(),
                path: hit_path(dir_id, meta),
                snippet: r.snippet,
                score: r.score,
                line: r.line,
                match_text: r.match_text,
                match_kind: Some("vector".into()),
            });
        }
        if hits.is_empty() {
            return self.search_keyword_as_content(query).await;
        }
        Ok(hits)
    }
}

#[async_trait]
impl SearchService for LibrarySearchService {
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        match query.mode {
            SearchMode::Vector => self.search_vector(query).await,
            _ => self.search_keyword(query).await,
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(snip.contains("你"));
    }

    #[test]
    fn snippet_in_cjk_body_does_not_panic() {
        let body = "前缀。".repeat(40) + "关键词" + &"后缀。".repeat(40);
        let folded = Folded::new(body);
        let snip = snippet(&folded, &"关键词".to_lowercase(), 40);
        assert!(snip.contains("关键词"));
        assert!(snip.chars().count() <= 40 * 2 + "关键词".chars().count() + 2);
    }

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
        let (s, e) = folded.find(&"i̇".to_lowercase()).expect("match");
        assert_eq!(&body[s..e], "İ");
    }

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

    #[test]
    fn folded_find_keeps_unicode_folding_semantics() {
        let folded = Folded::new("ΟΔΟΣ".to_string());
        assert!(folded.lower.contains(&"οδος".to_lowercase()));
        assert!(folded.find(&"οδος".to_lowercase()).is_some());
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
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "PRD-方案".into(),
            content: "这里包含路由方案细节与评审".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "会议纪要".into(),
            content: "讨论了部署方案".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "无关".into(),
            content: "今天天气不错".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let hits = search
            .search(&SearchQuery::keyword("方案", 10))
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "PRD-方案");
        assert_eq!(hits[1].name, "会议纪要");
        assert!(!hits[0].path.is_empty());
    }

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
        let hits = search
            .search(&SearchQuery::keyword("归一化", 10))
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("归一化"));
        assert!(hits[0].line.is_some());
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
        let hits = search
            .search(&SearchQuery::keyword("keyword", 2))
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        let none = search
            .search(&SearchQuery::keyword("", 5))
            .await
            .unwrap();
        assert!(none.is_empty());
    }

    #[tokio::test]
    async fn title_mode_ignores_body_only_matches() {
        let (_tmp, docs, dirs, search) = setup().await;
        let lib = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "库".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: lib.dir_id.clone(),
            title: "标题命中".into(),
            content: "无关".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: lib.dir_id.clone(),
            title: "其他".into(),
            content: "正文含标题命中词".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let q = SearchQuery {
            keyword: "标题命中".into(),
            limit: 10,
            library_id: Some(lib.dir_id.clone()),
            mode: SearchMode::Title,
            case_sensitive: false,
            whole_word: false,
        };
        let hits = search.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "标题命中");
        assert_eq!(hits[0].match_kind.as_deref(), Some("title"));
    }

    #[tokio::test]
    async fn content_mode_returns_line_numbers() {
        let (_tmp, docs, dirs, search) = setup().await;
        let lib = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "库".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: lib.dir_id.clone(),
            title: "多行".into(),
            content: "第一行\n第二行含关键字\n第三行".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let q = SearchQuery {
            keyword: "关键字".into(),
            limit: 10,
            library_id: Some(lib.dir_id),
            mode: SearchMode::Content,
            case_sensitive: false,
            whole_word: false,
        };
        let hits = search.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, Some(2));
        assert_eq!(hits[0].match_text.as_deref(), Some("第二行含关键字"));
    }

    #[tokio::test]
    async fn library_scope_excludes_other_libraries() {
        let (_tmp, docs, dirs, search) = setup().await;
        let a = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "A".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let b = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "B".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: a.dir_id.clone(),
            title: "仅A".into(),
            content: "scope-token-aaa".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: b.dir_id.clone(),
            title: "仅B".into(),
            content: "scope-token-aaa".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let q = SearchQuery {
            keyword: "scope-token-aaa".into(),
            limit: 10,
            library_id: Some(a.dir_id),
            mode: SearchMode::Content,
            case_sensitive: false,
            whole_word: false,
        };
        let hits = search.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "仅A");
    }

    #[tokio::test]
    async fn vector_mode_with_empty_index_degrades_to_content_without_indexing() {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let vectors = VectorIndex::open_in_memory(None);
        let docs = Arc::new(LibraryDocumentService::new(store.clone()));
        let dirs = Arc::new(LibraryDirectoryService::new(store.clone()));
        let search = Arc::new(
            LibrarySearchService::new(store.clone()).with_vectors(vectors.clone()),
        );

        let lib = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "库".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: lib.dir_id.clone(),
            title: "笔记".into(),
            content: "正文含唯一标记 unique-vector-degrade-token".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();

        assert_eq!(vectors.chunk_count(std::slice::from_ref(&lib.dir_id)), 0);

        let q = SearchQuery {
            keyword: "unique-vector-degrade-token".into(),
            limit: 10,
            library_id: Some(lib.dir_id.clone()),
            mode: SearchMode::Vector,
            case_sensitive: false,
            whole_word: false,
        };
        let hits = search.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].match_kind.as_deref(), Some("content"));
        // Search must not have triggered catch-up / indexing.
        assert_eq!(vectors.chunk_count(std::slice::from_ref(&lib.dir_id)), 0);
        assert_eq!(vectors.chunk_count(&[]), 0);
    }

    #[tokio::test]
    async fn vector_mode_degrades_when_embed_unavailable_even_if_chunks_exist() {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        // Point embed at a closed port so query embed fails → empty ranked.
        let vectors = VectorIndex::open_in_memory(Some(
            "http://127.0.0.1:1/v1".into(),
        ));
        let ch = crate::service::chunk::BodyChunk {
            text: "seeded chunk".into(),
            line: 1,
        };
        vectors
            .replace_rows(
                "doc-seed",
                "lib-seed",
                "t0",
                &[ch],
                &[vec![1.0f32, 0.0, 0.0]],
            )
            .unwrap();
        assert!(vectors.chunk_count(&["lib-seed".to_string()]) > 0);

        let docs = Arc::new(LibraryDocumentService::new(store.clone()));
        let dirs = Arc::new(LibraryDirectoryService::new(store.clone()));
        let search = Arc::new(
            LibrarySearchService::new(store.clone()).with_vectors(vectors.clone()),
        );
        let lib = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "库".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: lib.dir_id.clone(),
            title: "笔记".into(),
            content: "正文含降级标记 degrade-when-embed-down".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();

        let before = vectors.chunk_count(&[]);
        let q = SearchQuery {
            keyword: "degrade-when-embed-down".into(),
            limit: 10,
            library_id: Some(lib.dir_id),
            mode: SearchMode::Vector,
            case_sensitive: false,
            whole_word: false,
        };
        let hits = search.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].match_kind.as_deref(), Some("content"));
        assert_eq!(
            vectors.chunk_count(&[]),
            before,
            "search must not mutate the vector index"
        );
    }
}
