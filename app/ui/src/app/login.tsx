import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { locked, signIn } from "../shared/api.ts";
import { createAction } from "../shared/state.ts";
import { t } from "../shared/text.ts";
import { Button } from "../shared/ui/button.tsx";
import { Switch, TextField } from "../shared/ui/field.tsx";
import { ErrorNote } from "../shared/ui/status.tsx";

export function Login(): JSX.Element {
  const [name, setName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [remember, setRemember] = createSignal(true);
  const { busy, error, run } = createAction();
  return (
    <form
      class="login"
      onSubmit={(event) => {
        event.preventDefault();
        void run(() => signIn(name(), password(), remember()));
      }}
    >
      <Show when={locked() === "page"}>
        <h1>{t().signIn}</h1>
      </Show>
      <TextField label={t().name} value={name()} onValue={setName} autocomplete="username" autofocus />
      <TextField
        label={t().password}
        type="password"
        value={password()}
        onValue={setPassword}
        autocomplete="current-password"
        hint={t().signInHint}
      />
      <Switch label={t().remember} checked={remember()} onChange={setRemember} />
      <ErrorNote text={error()} />
      <Button type="submit" kind="primary" busy={busy()}>
        {t().signIn}
      </Button>
    </form>
  );
}
