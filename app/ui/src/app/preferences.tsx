import type { JSX } from "@solidjs/web";
import type { Lang } from "../shared/i18n.ts";
import { lang, LANGS, setLang } from "../shared/i18n.ts";
import { t } from "../shared/text.ts";
import { accent, ACCENTS, setAccent, setTheme, theme, THEMES } from "../shared/theme.ts";
import { Menu } from "../shared/ui/menu.tsx";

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
        items={[
          ...THEMES.map((value) => ({ label: t()[value], icon: value, checked: value === theme(), onSelect: () => setTheme(value) })),
          ...ACCENTS.map((value) => ({ label: t()[value], checked: value === accent(), onSelect: () => setAccent(value) })),
        ]}
      />
    </>
  );
}
