import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import type { Details as Description } from "../../shared/types.ts";
import { Select, TextField } from "../../shared/ui/field.tsx";
import { Poster } from "../../shared/ui/poster.tsx";
import { PosterSearch } from "./posters.tsx";
import { categoryOptions, t } from "./text.ts";
import { searchTitle } from "./title.ts";

type FieldsProps = {
  value: Description;
  onValue: (value: Description) => void;
  /** Only the category suits many torrents at once. */
  many?: boolean;
  placeholder?: string;
  disabled?: boolean;
};

export function DescriptionFields(props: FieldsProps): JSX.Element {
  const change = (part: Partial<Description>): void => props.onValue({ ...props.value, ...part });
  return (
    <div class="description">
      <Show when={!props.many} fallback={<p class="note">{t().many}</p>}>
        <Poster src={props.value.poster.trim()} category={props.value.category} />
        <TextField
          label={t().titleLabel}
          hint={t().titleHint}
          placeholder={props.placeholder}
          value={props.value.title}
          onValue={(title) => change({ title })}
          disabled={props.disabled}
        />
        <TextField
          label={t().poster}
          type="url"
          placeholder="https://"
          value={props.value.poster}
          onValue={(poster) => change({ poster })}
          disabled={props.disabled}
        />
      </Show>
      <Select
        label={t().category}
        value={props.value.category}
        options={categoryOptions(props.value.category)}
        onValue={(category) => change({ category })}
        disabled={props.disabled}
      />
      <Show when={!props.many}>
        <PosterSearch
          query={searchTitle(props.value.title.trim() || props.placeholder || "")}
          chosen={props.value.poster}
          onChoose={(poster) => change({ poster })}
          disabled={props.disabled}
        />
      </Show>
    </div>
  );
}

export const trimmed = (value: Description): Description => ({ ...value, title: value.title.trim(), poster: value.poster.trim() });
