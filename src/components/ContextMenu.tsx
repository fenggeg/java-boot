import {Dropdown} from "antd";
import type {MenuProps} from "antd";

/**
 * 统一右键菜单：固定坐标锚点 + antd Dropdown。
 * Tab 菜单 / 日志菜单 / 服务行菜单 / 项目头菜单共用本组件，
 * 替代此前分散在 App / LogContextMenu 的两套 1×1 锚点实现。
 */
export interface ContextMenuState {
  x: number;
  y: number;
}

interface Props {
  menu: ContextMenuState;
  items: MenuProps["items"];
  onClose: () => void;
}

export default function ContextMenu({menu, items, onClose}: Props) {
  return (
    <Dropdown
      open={true}
      trigger={["contextMenu"]}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      menu={{items}}
    >
      <div
        style={{
          position: "fixed",
          left: menu.x,
          top: menu.y,
          // 锚点必须非 0 尺寸：0x0 的 fixed 元素会被 rc-trigger 判定为
          // 不可见（offsetParent 为 null 且宽高为 0），导致弹层永不对齐
          width: 1,
          height: 1,
          opacity: 0,
          pointerEvents: "none",
        }}
      />
    </Dropdown>
  );
}