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
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: 内容区可滚动，必须能被
          键盘聚焦，否则只用键盘的用户无法翻页（axe `scrollable-region-focusable`，
          WAI 对可滚动区域也是这样建议的）。 */}
      <main className="min-h-0 flex-1 overflow-auto p-4" tabIndex={0}>
        <Outlet />
      </main>
    </div>
  );
}
