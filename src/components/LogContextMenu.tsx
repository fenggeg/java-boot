import {Dropdown} from "antd";

/**
 * 日志右键菜单：复制选中 / 复制全部 / 搜索选中 / 清空
 *
 * 从 LogViewer 拆出；动作回调由父组件处理（需要访问 filtered 日志与 store）。
 */

export interface LogContextMenuState {
  x: number;
  y: number;
  selectedText: string;
}

export type LogContextAction = "copy" | "copyAll" | "search" | "clear";

interface Props {
  menu: LogContextMenuState;
  onAction: (action: LogContextAction) => void;
  onClose: () => void;
}

export default function LogContextMenu({ menu, onAction, onClose }: Props) {
  return (
    <Dropdown
      open={true}
      trigger={["contextMenu"]}
      onOpenChange={(open) => { if (!open) onClose(); }}
      menu={{
        items: [
          {
            key: "copy",
            label: "复制选中",
            disabled: !menu.selectedText,
            onClick: () => onAction("copy"),
          },
          {
            key: "copyAll",
            label: "复制全部日志",
            onClick: () => onAction("copyAll"),
          },
          { type: "divider" as const },
          {
            key: "search",
            label: "搜索选中内容",
            disabled: !menu.selectedText,
            onClick: () => onAction("search"),
          },
          { type: "divider" as const },
          {
            key: "clear",
            label: "清空日志",
            danger: true,
            onClick: () => onAction("clear"),
          },
        ],
      }}
    >
      <div
        style={{
          position: "fixed",
          left: menu.x,
          top: menu.y,
          // 锚点必须非 0 尺寸：0x0 的 fixed 元素会被 rc-trigger 判定为
          // 不可见（offsetParent 为 null 且宽高为 0），导致弹层永不对齐、菜单无法显示
          width: 1,
          height: 1,
          opacity: 0,
          pointerEvents: "none",
        }}
      />
    </Dropdown>
  );
}
