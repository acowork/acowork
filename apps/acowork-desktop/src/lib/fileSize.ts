/**
 * 文件大小的人类可读形式（B / KB / MB / GB）。
 *
 * 为什么单独一处：chat 的附件胶囊（`AttachmentCapsule.formatAttachmentSize`）
 * 与调试面板（`DebugPanel.formatBytes`）各有一份，都带自己的舍入约定与
 * 「为什么不共用」的注释 —— 它们服务于行内副标题，刻意保持短。文档信息卡片
 * 是第三个调用方（文件大小是主信息，不是附注），与其复制第四份，不如给
 * 「字节数 → 人读」这一条规则一个中立的位置。三个调用方目前各自保持原样，
 * 不强行合并。
 */

const UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/**
 * 1024 进制、一位小数，超过 TB 停在 TB（文档库里不会有更大的单文件）。
 * 未知大小（`null`/`undefined`/负数/NaN）返回 `null`，调用方渲染占位而不是
 * 猜一个 `0 B` —— 「0 字节」和「不知道」是两件事。
 */
export function formatFileSize(bytes: number | null | undefined): string | null {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return null;
  }
  if (bytes < 1024) return `${bytes} B`;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${UNITS[unit]}`;
}
