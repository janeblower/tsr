import type { JSX } from "@solidjs/web";
import { createUniqueId, flush, For, Show } from "solid-js";
import type { IconName } from "./icons.tsx";
import { Lines } from "./lines.tsx";
import { Menu } from "./menu.tsx";

type FieldProps = {
  label: string;
  /** Keeps the label for screen readers only. */
  bare?: boolean;
  hint?: string;
  error?: string;
  /** What says elsewhere that the value is wrong, by its id. */
  describedby?: string;
  disabled?: boolean;
  placeholder?: string;
  autofocus?: boolean;
};

type FrameProps = { id: string; field: Pick<FieldProps, "label" | "bare" | "hint" | "error">; children: JSX.Element };

function Frame(props: FrameProps): JSX.Element {
  return (
    <div class="field">
      <label for={props.id} class={{ unseen: props.field.bare }}>
        {props.field.label}
      </label>
      {props.children}
      <Show when={props.field.error || props.field.hint}>
        <p id={`${props.id}-note`} class={["note", { bad: Boolean(props.field.error) }]}>
          <Lines text={props.field.error || props.field.hint || ""} />
        </p>
      </Show>
    </div>
  );
}

const noteOf = (id: string, props: FieldProps): string | undefined =>
  props.describedby ?? (props.error || props.hint ? `${id}-note` : undefined);

type TextFieldProps = FieldProps & {
  value: string;
  onValue: (value: string) => void;
  type?: "text" | "search" | "password" | "url";
  /** What browsers may fill in, such as `username`. */
  autocomplete?: "off" | "username" | "current-password";
};

export function TextField(props: TextFieldProps): JSX.Element {
  const id = createUniqueId();
  return (
    <Frame id={id} field={props}>
      <input
        id={id}
        class="input"
        type={props.type ?? "text"}
        value={props.value}
        placeholder={props.placeholder}
        disabled={props.disabled}
        autofocus={props.autofocus}
        autocomplete={props.autocomplete ?? "off"}
        spellcheck={false}
        aria-invalid={props.error || props.describedby ? "true" : undefined}
        aria-describedby={noteOf(id, props)}
        onInput={(event) => props.onValue(event.currentTarget.value)}
      />
    </Frame>
  );
}

type NumberFieldProps = Pick<FieldProps, "label" | "describedby" | "placeholder"> & {
  /** Whole and not negative; `null` is an empty field. */
  value: number | null;
  onValue: (value: number | null) => void;
  /** Shown before the number, so that all numbers end at one line. */
  unit?: string;
};

// Not type="number": there the arrows of a remote would change the number instead of leaving it.
export function NumberField(props: NumberFieldProps): JSX.Element {
  return (
    <div class="field">
      <span class="number">
        <Show when={props.unit}>
          <span class="unit">{props.unit}</span>
        </Show>
        <input
          class="input"
          aria-label={props.label}
          inputmode="numeric"
          maxlength={12}
          value={props.value || ""}
          placeholder={props.placeholder}
          autocomplete="off"
          aria-invalid={props.describedby ? "true" : undefined}
          aria-describedby={props.describedby}
          onInput={(event) => {
            const digits = event.currentTarget.value.replace(/\D/g, "");
            props.onValue(digits === "" ? null : Number(digits));
            flush();
            event.currentTarget.value = String(props.value || "");
          }}
        />
      </span>
    </div>
  );
}

type SliderProps = Pick<FieldProps, "label"> & {
  /** A place on the slider, from 0 to `last`. */
  value: number;
  last: number;
  /** What this place stands for. */
  text: string;
  /** It grows to the left. */
  back?: boolean;
  onValue: (value: number) => void;
};

export function Slider(props: SliderProps): JSX.Element {
  return (
    <input
      class={["slider", { leftward: props.back }]}
      style={{ "--at": String(props.value / props.last) }}
      type="range"
      min={0}
      max={props.last}
      value={props.value}
      aria-label={props.label}
      aria-valuetext={props.text}
      onInput={(event) => props.onValue(event.currentTarget.valueAsNumber)}
      onKeyDown={(event) => {
        // Safari would move it against the arrow.
        const step = { ArrowLeft: 1, ArrowRight: -1 }[event.key];
        if (props.back && step && !event.altKey && !event.metaKey) {
          event.preventDefault();
          props.onValue(Math.min(props.last, Math.max(0, props.value + step)));
        }
      }}
    />
  );
}

type TextAreaProps = FieldProps & {
  value: string;
  onValue: (value: string) => void;
  rows?: number;
};

export function TextArea(props: TextAreaProps): JSX.Element {
  const id = createUniqueId();
  return (
    <Frame id={id} field={props}>
      <textarea
        id={id}
        class="input"
        rows={props.rows ?? 3}
        value={props.value}
        placeholder={props.placeholder}
        disabled={props.disabled}
        autofocus={props.autofocus}
        spellcheck={false}
        aria-invalid={props.error || props.describedby ? "true" : undefined}
        aria-describedby={noteOf(id, props)}
        onInput={(event) => props.onValue(event.currentTarget.value)}
      />
    </Frame>
  );
}

type SwitchProps = {
  label: string;
  hint?: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
};

export function Switch(props: SwitchProps): JSX.Element {
  const id = createUniqueId();
  return (
    <div class="field">
      <label class="switch">
        <input
          type="checkbox"
          role="switch"
          checked={props.checked}
          disabled={props.disabled}
          aria-describedby={props.hint ? `${id}-note` : undefined}
          onChange={(event) => props.onChange(event.currentTarget.checked)}
        />
        <span>{props.label}</span>
      </label>
      <Show when={props.hint}>
        {(hint) => (
          <p id={`${id}-note`} class="note">
            <Lines text={hint()} />
          </p>
        )}
      </Show>
    </div>
  );
}

type ChoicesProps<T> = {
  label: string;
  value: T;
  options: ReadonlyArray<{ value: T; label: string }>;
  /** What says elsewhere that the choice is wrong, by its id. */
  describedby?: string;
  onValue: (value: T) => void;
};

/** One of a few, all in sight. */
export function Choices<T extends string | boolean>(props: ChoicesProps<T>): JSX.Element {
  return (
    <div
      class="choices"
      role="radiogroup"
      aria-label={props.label}
      aria-invalid={props.describedby ? "true" : undefined}
      aria-describedby={props.describedby}
    >
      <For each={props.options} keyed={(option) => option.value}>
        {(option) => (
          <button
            type="button"
            role="radio"
            aria-checked={option().value === props.value ? "true" : "false"}
            onClick={() => {
              if (option().value !== props.value) {
                props.onValue(option().value);
              }
            }}
          >
            {option().label}
          </button>
        )}
      </For>
    </div>
  );
}

type SelectProps<T extends string> = Pick<FieldProps, "label" | "bare" | "hint" | "disabled"> & {
  icon?: IconName;
  value: T;
  options: ReadonlyArray<{ value: T; label: string }>;
  onValue: (value: T) => void;
};

// Not <select>: there the arrows of a remote would change the value instead of leaving it.
export function Select<T extends string>(props: SelectProps<T>): JSX.Element {
  const id = createUniqueId();
  const chosen = (): string => props.options.find((option) => option.value === props.value)?.label ?? props.value;
  return (
    <Frame id={id} field={props}>
      <Menu
        id={id}
        label={`${props.label}: ${chosen()}`}
        title={props.label}
        icon={props.icon}
        text={chosen()}
        disabled={props.disabled}
        items={props.options.map((option) => ({
          label: option.label,
          checked: option.value === props.value,
          onSelect: () => props.onValue(option.value),
        }))}
      />
    </Frame>
  );
}
