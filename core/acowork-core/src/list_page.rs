//! 列表分页：**所有服务**的 REST 列表接口共用的一个信封。
//!
//! 字段名与 `acowork_core::mcp_page::paginate` 同构（design 36 §6.2：分页信封
//! 与 `pm_*` 同构）—— `total` / `offset` / `limit` / `returned` / `has_more`。
//! 唯一不同是条目键固定叫 `items`：MCP 每个工具可以有自己的一把
//! （`tasks` / `projects` / …），REST 若也各叫各的，客户端"所有列表同一套翻页
//! 代码"就不成立 —— 这正是统一行为要买的东西。
//!
//! 没有 `notice`：那是给 LLM 看的截断提示，REST 调用方读 `has_more` 就够了。
//!
//! 两套默认值的分工：MCP 是 agent 的上下文窗口（`mcp_page`: 20 / 10），REST 是
//! 一屏表格（这里: 200 / 50）。

use serde::{Deserialize, Serialize};

/// 不传 `limit` 时的一页条数。**默认分页**是这条契约的重点：一个不翻页的
/// 调用方最多拿走这么多，而不是整库。
pub const DEFAULT_LIST_PAGE: usize = 50;

/// 单页上限。客户端说 `limit=100000` 也只是要一整页的上限，不是"没有分页"。
pub const MAX_LIST_PAGE: usize = 200;

/// `?limit=&offset=`，没有别的查询参数的列表接口用它。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PageQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: usize,
}

/// 解析生效的 `limit`（缺省 [`DEFAULT_LIST_PAGE`]，封顶 [`MAX_LIST_PAGE`]）。
pub fn resolve_limit(limit: Option<usize>) -> usize {
    limit.unwrap_or(DEFAULT_LIST_PAGE).clamp(1, MAX_LIST_PAGE)
}

/// 统一列表信封。
#[derive(Debug, Serialize)]
pub struct ListPage<T> {
    pub items: Vec<T>,
    /// **切页之前**的命中总数（客户端据此算总页数，不再数 `items.length`）。
    pub total: usize,
    pub offset: usize,
    /// 生效的页大小（已按 [`resolve_limit`] 收敛），不是客户端原样传回来的值。
    pub limit: usize,
    pub returned: usize,
    pub has_more: bool,
}

/// 只读解引用到本页条目：`page.len()` / `page[0]` / `for x in page` 直接能用，
/// 不想碰信封的调用方（和测试）不必先写 `.items`。
impl<T> std::ops::Deref for ListPage<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<T> ListPage<T> {
    /// `items` 已是本页；`total` 是切页前的全集大小。
    pub fn new(items: Vec<T>, total: usize, offset: usize, limit: usize) -> Self {
        let has_more = offset.saturating_add(items.len()) < total;
        Self::with_has_more(items, total, offset, limit, has_more)
    }

    /// 同 [`ListPage::new`]，但 `has_more` 由调用方给 —— 分页单元与 `items`
    /// 不是同一个东西时，`offset + returned < total` 这个算术不成立：PM 的
    /// `with_subtasks` 数的是**列根**，`items` 却是列根 + 它们的整棵子树，
    /// `returned` 因此可以大于 `total`。只能由分页方自己数还剩没剩。
    pub fn with_has_more(
        items: Vec<T>,
        total: usize,
        offset: usize,
        limit: usize,
        has_more: bool,
    ) -> Self {
        let returned = items.len();
        Self {
            items,
            total,
            offset,
            limit,
            returned,
            has_more,
        }
    }

    /// 内存里切一页（列表本身已在内存里的那些接口）。
    pub fn of(all: Vec<T>, offset: usize, limit: Option<usize>) -> Self {
        let limit = resolve_limit(limit);
        let total = all.len();
        let items = all.into_iter().skip(offset).take(limit).collect();
        Self::new(items, total, offset, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_limit_and_reports_the_effective_one() {
        assert_eq!(resolve_limit(None), DEFAULT_LIST_PAGE);
        assert_eq!(resolve_limit(Some(0)), 1);
        assert_eq!(resolve_limit(Some(100_000)), MAX_LIST_PAGE);
        assert_eq!(resolve_limit(Some(30)), 30);
    }

    #[test]
    fn page_math() {
        let all: Vec<u32> = (0..120).collect();
        let first = ListPage::of(all.clone(), 0, Some(50));
        assert_eq!(first.total, 120);
        assert_eq!(first.returned, 50);
        assert_eq!(first.limit, 50);
        assert!(first.has_more);

        let last = ListPage::of(all, 100, Some(50));
        assert_eq!((last.returned, last.has_more), (20, false));

        // 越界 offset：空页，不得报 has_more
        let past = ListPage::of((0..10).collect::<Vec<u32>>(), 99, None);
        assert_eq!((past.returned, past.has_more, past.total), (0, false, 10));
    }
}
