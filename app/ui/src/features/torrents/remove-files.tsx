import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { Switch } from "../../shared/ui/field.tsx";
import { Icon } from "../../shared/ui/icons.tsx";
import { t } from "./text.ts";

type RemoveFilesProps = {
  label: string;
  hint: string;
  /** Parts of them would be left in S3. */
  half: boolean;
  checked: boolean;
  onChange: (checked: boolean) => void;
};

/** Whether what was downloaded goes with a torrent. */
export function RemoveFiles(props: RemoveFilesProps): JSX.Element {
  return (
    <>
      <Switch label={props.label} hint={props.hint} checked={props.checked} onChange={props.onChange} />
      <Show when={props.half && !props.checked}>
        <div class="caution" role="alert">
          <Icon name="alert" />
          <span>{t().leftInS3}</span>
        </div>
      </Show>
    </>
  );
}
