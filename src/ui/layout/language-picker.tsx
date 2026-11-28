import { useTranslation } from "react-i18next";

/** 支持的语言；顺序即选择器里的顺序。 */
export const LANGUAGES = ["zh-CN", "en"] as const;
export type Language = (typeof LANGUAGES)[number];

const STORAGE_KEY = "mien.language";

/** 读取上次选择的语言；没有记录或值不合法时返回 `null`，交给 i18next 的默认值。 */
export function storedLanguage(storage: Pick<Storage, "getItem">): Language | null {
  const value = storage.getItem(STORAGE_KEY);
  return LANGUAGES.includes(value as Language) ? (value as Language) : null;
}

/** 记住选择的语言；存储不可用（隐私模式、配额）时静默跳过，不影响界面。 */
export function rememberLanguage(storage: Pick<Storage, "setItem">, language: Language): void {
  try {
    storage.setItem(STORAGE_KEY, language);
  } catch {
    // 存不下就只在本次会话生效，不因此打断用户。
  }
}

/** 语言选择器。切换立即生效，并写入本地存储供下次启动恢复。 */
export function LanguagePicker() {
  const { i18n, t } = useTranslation();
  const current = i18n.language;

  return (
    <label className="flex items-center gap-2 text-xs sm:ml-auto">
      <span className="text-muted-foreground">{t("language.label")}</span>
      <select
        className="max-w-[8rem] rounded border border-border bg-transparent px-2 py-1 text-xs"
        value={current}
        onChange={(event) => {
          const next = event.target.value as Language;
          void i18n.changeLanguage(next);
          rememberLanguage(window.localStorage, next);
        }}
      >
        {LANGUAGES.map((language) => (
          <option key={language} value={language}>
            {t(`language.${language}`)}
          </option>
        ))}
      </select>
    </label>
  );
}
