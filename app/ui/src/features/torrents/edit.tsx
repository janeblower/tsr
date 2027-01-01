import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import { editTorrent } from "../../shared/api.ts";
import { createAction } from "../../shared/state.ts";
import type { Details as Description, Torrent } from "../../shared/types.ts";
import { Button } from "../../shared/ui/button.tsx";
import { Dialog } from "../../shared/ui/dialog.tsx";
import { ErrorNote } from "../../shared/ui/status.tsx";
import { DescriptionFields, trimmed } from "./fields.tsx";
import { t } from "./text.ts";

// Closed by accident, a form opens again as it was left.
const drafts = new Map<string, Description>();

/** `torrent` is the one to begin with; what the list learns later does not touch the fields. */
export function EditDialog(props: { torrent: Torrent; onClose: () => void; onSaved: () => void }): JSX.Element {
  const { hash, title, category, poster, name } = props.torrent;
  const [value, setValue] = createSignal<Description>(drafts.get(hash) ?? { title, category, poster });
  const change = (next: Description): void => {
    drafts.set(hash, next);
    setValue(next);
  };
  const { busy, error, run } = createAction();
  const save = async (): Promise<void> => {
    if (await run(() => editTorrent(hash, trimmed(value())))) {
      drafts.delete(hash);
      props.onClose();
      props.onSaved();
    }
  };
  return (
    <Dialog title={t().editTitle} onClose={() => props.onClose()}>
      <form
        class="torrent-form"
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <DescriptionFields value={value()} onValue={change} placeholder={name} />
        <ErrorNote text={error()} />
        <div class="buttons">
          <Button type="submit" kind="primary" busy={busy()}>
            {t().saveChanges}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
