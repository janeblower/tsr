import type { JSX } from "@solidjs/web";
import type { Lang } from "./i18n.ts";
import { lang, LANGS, setLang } from "./i18n.ts";
import { t } from "./text.ts";
import { setTheme, theme, THEMES } from "./theme.ts";
import { Menu } from "./ui/menu.tsx";

const NAMES: Record<Lang, string> = { ru: "Русский", en: "English" };

/** What this browser remembers, not the server. */
export function Preferences(): JSX.Element {
  return (
    <>
      <Menu
        icon="globe"
        label={`${t().language}: ${NAMES[lang()]}`}
        title={t().language}
        items={LANGS.map((value) => ({ label: NAMES[value], checked: value === lang(), onSelect: () => setLang(value) }))}
      />
      <Menu
        icon={theme()}
        label={`${t().theme}: ${t()[theme()]}`}
        title={t().theme}
        items={THEMES.map((value) => ({ label: t()[value], icon: value, checked: value === theme(), onSelect: () => setTheme(value) }))}
      />
    </>
  );
}
