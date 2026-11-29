/**
 * 图标：统一 16×16 网格、1.5 描边、`currentColor`。
 *
 * 不用 emoji 或 Unicode 字符冒充图标——它们在不同字体下尺寸和基线都不同。
 * 新增图标时沿用同一网格与描边宽度，保持视觉一致。
 */

const base = {
  width: 16,
  height: 16,
  viewBox: "0 0 16 16",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.5,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
};

/** 下拉触发器用；只表示"可展开"，不表示方向语义。 */
export function ChevronDown() {
  return (
    <svg {...base}>
      <title>打开</title>
      <path d="M4 6.5 8 10.5 12 6.5" />
    </svg>
  );
}

/** 当前选中项标记。 */
export function Check() {
  return (
    <svg {...base}>
      <title>已选中</title>
      <path d="M3.5 8.5 6.5 11.5 12.5 4.5" />
    </svg>
  );
}
