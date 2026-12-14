import { Outlet } from "react-router";
import { LanguagePicker } from "./language-picker";
import { Nav } from "./nav";

/** 应用骨架：顶栏 + 内容区。 */
export function AppLayout() {
  return (
    <div className="flex h-full flex-col">
      {/* 390px 下导航与语言选择器必须换行，否则整个页面横向滚动（PRD-FR-058）。 */}
      <header className="flex flex-wrap items-center gap-x-4 gap-y-2 border-border border-b px-3 py-2">
        <span className="font-mono text-sm tracking-tight">Mien</span>
        <Nav />
        <LanguagePicker />
      </header>
      {/* `relative` 不只是样式：它是滚动容器的包含块。没有它，内容里
          绝对定位的节点（例如表单末尾的 `sr-only` live region）会以初始包含块
          为参照，落在文档底部并撑出第二个滚动条——`overflow: auto` 裁不到
          包含块在自己外面的子盒子。 */}
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: 内容区可滚动，必须能被
          键盘聚焦，否则只用键盘的用户无法翻页（axe `scrollable-region-focusable`，
          WAI 对可滚动区域也是这样建议的）。 */}
      <main className="relative min-h-0 flex-1 overflow-auto p-4" tabIndex={0}>
        <Outlet />
      </main>
    </div>
  );
}
