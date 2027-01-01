import assert from "node:assert/strict";
import { test } from "node:test";
import { flush } from "solid-js";
import { LANGS, setLang } from "../../shared/i18n.ts";
import { t } from "./text.ts";

void test("the hint of a choice has a line for every option, in the order of the buttons", () => {
  for (const lang of LANGS) {
    setLang(lang);
    flush();
    const { off, auto, on, byTime, bySize } = t();
    const hints = [
      ...[t().dhtHint, t().pexHint, t().utpHint, t().encryption_threadHint, t().no_authHint, t().mdnsHint, t().trackersHint].map(
        (hint) => ({
          hint,
          options: [off, on],
        }),
      ),
      ...[t().ipv6Hint, t().encryptionHint].map((hint) => ({ hint, options: [off, auto, on] })),
      { hint: t().bufferHint, options: [byTime, bySize] },
    ];
    for (const { hint, options } of hints) {
      const lines = hint.split("\n");
      for (const [at, option] of options.entries()) {
        assert.ok(new RegExp(`^${option}( —|:) `).test(lines[at] ?? ""), `${option}: ${hint}`);
      }
    }
  }
});
