import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { signedIn, signOut } from "../../shared/api.ts";
import { Button } from "../../shared/ui/button.tsx";
import { CopyButton } from "../../shared/ui/copy-button.tsx";
import { confirm } from "../../shared/ui/dialog.tsx";
import { discard, unsaved } from "./form.ts";
import { Line } from "./rows.tsx";
import { isNear } from "./rules.ts";
import { t } from "./text.ts";

/** Where this page is open, for other programs. */
export function Address(): JSX.Element {
  return (
    <Line label={t().address} hint={isNear(location) ? t().addressLocal : t().addressHint} long>
      <div class="field act">
        <code>{location.origin}</code>
        <CopyButton text={location.origin}>{t().copy}</CopyButton>
      </div>
    </Line>
  );
}

/** Only for those who came with a password. */
export function SignOut(props: { onSignOut: () => void }): JSX.Element {
  const leave = async (): Promise<void> => {
    if (unsaved() && !(await confirm({ title: t().leaveEdits, text: t().editsLost, action: t().signOut, danger: true }))) {
      return;
    }
    discard();
    props.onSignOut();
    signOut();
  };
  return (
    <Show when={signedIn()}>
      <div class="leave">
        <Button icon="signout" onClick={() => void leave()}>
          {t().signOut}
        </Button>
      </div>
    </Show>
  );
}
