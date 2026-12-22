/**
 * 日志行渲染纯逻辑：级别分类 / 来源样式 / 搜索高亮
 *
 * 从 LogViewer 提取，虚拟滚动常量一并收纳。
 */
import type React from "react";

export type LogLevel = "all" | "info" | "warn" | "error";

// 预编译日志分类正则，避免 classifyLine 每行调用时重复创建 RegExp 对象。
// 注意：Java 异常类名（如 NullPointerException）的 exception 前缀不是单词边界，
// 因此 exception/error/fatal 不要求前边界，只要求后边界。
const ERROR_RE = /(?:exception|error|fatal)\b|\bfail(?:ed)?\b/;
const WARN_RE = /\b(warn(?:ing)?)\b/;

export function classifyLine(line: string): "info" | "warn" | "error" {
  const lower = line.toLowerCase();
  if (ERROR_RE.test(lower)) return "error";
  if (WARN_RE.test(lower)) return "warn";
  return "info";
}

export function matchLevel(line: string, level: LogLevel): boolean {
  if (level === "all") return true;
  return classifyLine(line) === level;
}

export function sourceClass(source: string): string {
  if (source.includes("mvn")) return "mvn";
  return "app";
}

// 虚拟滚动常量：单行高度与上下超采行数
export const LINE_HEIGHT = 19;
export const OVERSCAN = 30;

/** 渲染单行日志时，高亮搜索匹配片段 */
export function renderLine(text: string, regex: RegExp | null): React.ReactNode {
  if (!regex) return text;
  const parts: React.ReactNode[] = [];
  let last = 0;
  let m: RegExpExecArray | null;
  // 重置 regex lastIndex（全局 g flag）
  regex.lastIndex = 0;
  let i = 0;
  while ((m = regex.exec(text)) !== null) {
    if (m.index > last) parts.push(text.slice(last, m.index));
    parts.push(
      <mark className="log-highlight" key={i++}>
        {m[0]}
      </mark>
    );
    last = m.index + m[0].length;
    // 防止零宽匹配死循环
    if (m[0] === "") regex.lastIndex++;
  }
  if (last < text.length) parts.push(text.slice(last));
  return parts;
}
