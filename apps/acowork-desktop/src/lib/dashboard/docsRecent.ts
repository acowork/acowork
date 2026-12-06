/**
 * Docs 段的取数：**今天改过的文档**。
 *
 * ## 为什么不是一次请求
 *
 * doc 服务没有"全库按更新时间倒序列出"的出口：`GET /docs?dir_id=` 是**单目录**
 * 列举，`GET /tree?dir_id=` 返回的是**该目录的直接子项**（`TreeNode.files` +
 * `TreeNode.dirs`，非递归）。所以"今天改过"要么加一个服务端聚合端点（P1，
 * 见设计评审 §2.2），要么在客户端按目录往下走一遍。
 *
 * P0 选后者，并把代价写成参数：**目录数上限**（`maxDirs`）与**每批并发**
 * （`concurrency`）。达到上限时返回 `truncated: true` —— 卡片据此显示"已达
 * 扫描上限"，而不是把一个不完整的数字说成完整。
 *
 * ## 分层
 *
 * 这一层不认识 HTTP：`fetchTree` 由调用方注入（store 传 `docApi.getTree`），
 * 于是整段逻辑可以用一个假树在单测里跑，不需要网络。
 */

import { docFileName, docPathOf, type DocTreeNode } from "../doc-types";
import { isOnLocalDay } from "./time";
import { docRowFromMeta, type DocRow } from "./types";

/** 拉一层直接子项。store 传 `docApi.getTree`。 */
export type TreeFetcher = (dirId: string) => Promise<DocTreeNode>;

export interface WalkOptions {
  /** 最多扫多少个目录（含根）。默认 200 —— 单机文档库的量级足够。 */
  maxDirs?: number;
  /** 每批并发几个目录。默认 6：本地服务，再高也只是把队列排到 socket 里。 */
  concurrency?: number;
}

export interface RecentDocsResult {
  rows: DocRow[];
  /** 实际扫过的目录数。 */
  dirsScanned: number;
  /** 撞上 `maxDirs` 而没扫完 —— 数字不完整，必须让用户看见。 */
  truncated: boolean;
}

export const DEFAULT_MAX_DIRS = 200;
export const DEFAULT_CONCURRENCY = 6;

/**
 * 从若干库根出发，BFS 扫一遍，收下"今天更新过"的文档。
 *
 * 目录拉取失败不致命：那一个子树算没扫到（`truncated` 保持原样，行数变少），
 * 因为首页的一张卡不该把整个工作台拖成错误态 —— 是否降级由**库根**那次
 * 请求决定（它失败 = 整个来源 unavailable）。
 */
export async function walkRecentDocs(
  fetchTree: TreeFetcher,
  roots: ReadonlyArray<string>,
  nowMs: number,
  options: WalkOptions = {},
): Promise<RecentDocsResult> {
  const maxDirs = options.maxDirs ?? DEFAULT_MAX_DIRS;
  const concurrency = Math.max(1, options.concurrency ?? DEFAULT_CONCURRENCY);

  const rows: DocRow[] = [];
  const seen = new Set<string>();
  let queue = roots.filter((id) => !!id);
  let dirsScanned = 0;
  let truncated = false;

  while (queue.length > 0) {
    if (dirsScanned >= maxDirs) {
      truncated = true;
      break;
    }
    const batch = queue.slice(0, Math.min(concurrency, maxDirs - dirsScanned));
    queue = queue.slice(batch.length);
    dirsScanned += batch.length;

    const nodes = await Promise.all(
      batch.map((dirId) =>
        seen.has(dirId)
          ? null
          : fetchTree(dirId).catch(() => null),
      ),
    );
    batch.forEach((dirId) => seen.add(dirId));

    for (const node of nodes) {
      if (!node) continue;
      for (const file of node.files) {
        if (!isOnLocalDay(file.updated_at, nowMs)) continue;
        rows.push(docRowFromMeta(file, docPathOf(node.path, docFileName(file))));
      }
      for (const dir of node.dirs) {
        if (!seen.has(dir.dir_id)) queue.push(dir.dir_id);
      }
    }
  }

  rows.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  return { rows, dirsScanned, truncated };
}