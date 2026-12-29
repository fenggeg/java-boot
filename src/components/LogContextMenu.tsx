import ContextMenu from "./ContextMenu";

/**
 * 日志右键菜单：复制选中 / 复制全部 / 搜索选中 / 清空
 *
 * 动作回调由父组件处理（需要访问 filtered 日志与 store）；
 * 弹层实现统一走 ContextMenu 组件。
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
    <ContextMenu
      menu={menu}
      onClose={onClose}
      items={[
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
      ]}
    />
  );
}