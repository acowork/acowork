/**
 * 文档路径的**显示标签**：把路径里的容器 id 换成它的人类名字。
 *
 * 文档库把项目文档放在以项目 id 命名的目录下（`Projects/p-66e68d1a/技术方案/…`），
 * 那不是给用户看的 —— 首屏上七行路径有七次 `p-66e68d1a` 时，一行都读不出区别。
 *
 * 三件事写死在这里，因为它们都是"显示"的决定，不该散到视图里：
 * - **只按整段匹配**：文件名恰好叫 `p-66e68d1a` 不会被改名（它没带 `.md` 那是
 *   用户自己起的名，不是容器目录）；
 * - **解析不出来就保持原样**：项目没装载出来时显示 id，绝不显示空字符串 ——
 *   一个空格子比一串 id 更让人以为文档丢了；
 * - **名字里的斜杠换成全角**：`A/B` 项目名若不处理，路径会凭空多出一层。
 */

/** 解析 id → 名字要的最小形状（`PmProject` 的子集，测试不必造全量）。 */
export interface NamedContainer {
  id: string;
  title: string;
}

/** 名字里会破坏路径层级或读起来像分隔符的字符，统一换成全角。 */
function safeSegment(title: string): string {
  return title.replace(/\//g, "／").replace(/\\/g, "＼");
}

/**
 * `Projects/p-66e68d1a/技术方案/x.md` → `Projects/工作台 Dashboard v2/技术方案/x.md`
 *
 * `containers` 里没有的段原样保留；传入空数组等于不转换。
 */
export function docPathLabel(
  path: string,
  containers: ReadonlyArray<NamedContainer>,
): string {
  if (containers.length === 0) return path;
  const byId = new Map<string, string>();
  for (const container of containers) {
    const title = container.title?.trim();
    if (container.id && title) byId.set(container.id, safeSegment(title));
  }
  if (byId.size === 0) return path;
  const segments = path.split("/");
  let changed = false;
  const mapped = segments.map((segment) => {
    const title = byId.get(segment);
    if (title === undefined) return segment;
    changed = true;
    return title;
  });
  return changed ? mapped.join("/") : path;
}
