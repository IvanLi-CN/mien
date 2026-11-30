import * as RadixSelect from "@radix-ui/react-select";
import { Check, ChevronDown } from "./icons";

/** 一个可选值；`label` 是展示文案，`value` 是提交值。 */
export type SelectOption = { value: string; label: string };

/**
 * 下拉选择器。
 *
 * 用 Radix 而非原生 `<select>`：原生下拉在 macOS 上是系统外观，与这套深色
 * 设计系统割裂，且不支持键盘搜索与分组。Radix 版本保留完整键盘语义
 * （方向键、Home/End、字母跳转）与 `aria-*` 关联。
 */
export function Select({
  value,
  options,
  onChange,
  ariaLabel,
  placeholder,
  className,
}: {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  ariaLabel?: string;
  placeholder?: string;
  className?: string;
}) {
  return (
    <RadixSelect.Root onValueChange={onChange} value={value}>
      <RadixSelect.Trigger
        aria-label={ariaLabel}
        className={className === undefined ? "select" : `select ${className}`}
      >
        {/* 空字符串是一个真实取值（"全部"）。Radix 把 `""` 当作"无值"，
            只会渲染 placeholder，所以这里直接把当前选项的文案作为内容。 */}
        <span className="select__value">
          {options.find((option) => option.value === value)?.label ?? placeholder ?? value}
        </span>
        <RadixSelect.Icon className="select__icon">
          <ChevronDown />
        </RadixSelect.Icon>
      </RadixSelect.Trigger>
      <RadixSelect.Portal>
        {/* 与触发器同宽，否则 Radix 会按最短选项收窄成一条窄带（"全部"只有两项字）。 */}
        <RadixSelect.Content
          align="start"
          className="select__content"
          position="popper"
          sideOffset={4}
          // 固定向下。默认策略在"下方装不下整张菜单"时会翻到上方，挡住正在看的
          // 内容；这里改用视口内限高 + 内部滚动，展开方向始终可预期。
          side="bottom"
          sticky="always"
          collisionPadding={16}
          avoidCollisions={false}
        >
          <RadixSelect.Viewport className="select__viewport">
            {options.map((option) => (
              <RadixSelect.Item className="select__item" key={option.value} value={option.value}>
                <RadixSelect.ItemText>{option.label}</RadixSelect.ItemText>
                <RadixSelect.ItemIndicator className="select__indicator">
                  <Check />
                </RadixSelect.ItemIndicator>
              </RadixSelect.Item>
            ))}
          </RadixSelect.Viewport>
        </RadixSelect.Content>
      </RadixSelect.Portal>
    </RadixSelect.Root>
  );
}
