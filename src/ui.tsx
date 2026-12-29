import { Text, View, type JSX } from "nsh";
import { Button, Input, Switch } from "nsh/base";

export type ButtonTone = "primary" | "secondary" | "ghost" | "danger" | "success";

export function ActionButton(props: {
  label: string;
  onPress?: () => void;
  tone?: ButtonTone;
  disabled?: boolean;
  busy?: boolean;
  small?: boolean;
  testID?: string;
  accessibilityLabel?: string;
  align?: "start" | "center";
  class?: string;
}) {
  const tone = () => props.tone ?? "secondary";
  const colorClass = () => {
    switch (tone()) {
      case "primary":
        return "border-primary bg-primary text-primary-foreground active:bg-primary/90";
      case "danger":
        return "border-destructive bg-destructive text-primary-foreground active:bg-destructive/90";
      case "success":
        return "border-success bg-success text-primary-foreground active:bg-success/90";
      case "ghost":
        return "border-transparent bg-transparent text-foreground active:bg-muted";
      default:
        return "border-border bg-secondary text-secondary-foreground active:bg-secondary/80";
    }
  };
  return (
    <Button
      disabled={props.disabled ?? false}
      busy={props.busy ?? false}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      testID={props.testID}
      onPress={() => props.onPress?.()}
      class={
        "flex-row items-center gap-2 rounded-lg border transition-transform duration-150 active:scale-[0.97] motion-reduce:active:scale-100 motion-reduce:transition-none " +
        (props.align === "start" ? "justify-start " : "justify-center ") +
        (props.small ? "px-2.5 py-1.5 " : "px-3.5 py-2.5 ") +
        (props.disabled ? "opacity-40 " : "") +
        colorClass() +
        (props.class ? ` ${props.class}` : "")
      }
    >
      <Text
        class={
          "text-sm font-medium " +
          (tone() === "primary" || tone() === "danger" || tone() === "success"
            ? "text-primary-foreground"
            : tone() === "ghost"
              ? "text-foreground"
              : "text-secondary-foreground")
        }
      >
        {props.label}
      </Text>
    </Button>
  );
}

export function Card(props: {
  children?: JSX.Element | JSX.Element[];
  class?: string;
  style?: Record<string, unknown>;
}) {
  return (
    <View class={"gap-4 rounded-2xl border border-border bg-card p-5 " + (props.class ?? "")} style={props.style}>
      {props.children}
    </View>
  );
}

export function SectionTitle(props: { title: string; subtitle?: string; right?: JSX.Element }) {
  return (
    <View class="flex-row items-start justify-between gap-3">
      <View class="flex-1 gap-1">
        <Text class="text-base font-semibold text-card-foreground">{props.title}</Text>
        <If when={!!props.subtitle}>
          <Text class="text-xs leading-5 text-muted-foreground">{props.subtitle ?? ""}</Text>
        </If>
      </View>
      {props.right}
    </View>
  );
}

export function Field(props: {
  label: string;
  hint?: string;
  children: JSX.Element;
  required?: boolean;
}) {
  return (
    <View class="flex-1 gap-1.5">
      <Text class="text-xs font-medium text-muted-foreground">
        {props.label + (props.required ? " *" : "")}
      </Text>
      {props.children}
      <If when={!!props.hint}>
        <Text class="text-[11px] leading-4 text-muted-foreground">{props.hint ?? ""}</Text>
      </If>
    </View>
  );
}

export function TextInput(props: {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  masked?: boolean;
  multiline?: boolean;
  testID?: string;
  accessibilityLabel?: string;
  onSubmit?: (text: string) => void;
  editable?: boolean;
}) {
  return (
    <Input
      value={props.value}
      placeholder={props.placeholder ?? ""}
      masked={props.masked ?? false}
      multiline={props.multiline ?? false}
      readonly={props.editable === false}
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      autoCapitalize="none"
      autoCorrect={false}
      onChange={(event) => props.onChange(event.value)}
      onSubmit={(event) => props.onSubmit?.(event.text)}
      class="w-full rounded-lg border border-input bg-card text-foreground"
      style={
        props.multiline
          ? { minHeight: 86, paddingHorizontal: 12, paddingVertical: 10, fontSize: 13 }
          : { height: 38, paddingHorizontal: 12, fontSize: 13 }
      }
    />
  );
}

export function ToggleRow(props: {
  title: string;
  description?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  testID?: string;
}) {
  return (
    <View class="flex-row items-center justify-between gap-4 py-1">
      <View class="flex-1 gap-0.5">
        <Text class="text-sm font-medium text-card-foreground">{props.title}</Text>
        <If when={!!props.description}>
          <Text class="text-xs leading-5 text-muted-foreground">{props.description ?? ""}</Text>
        </If>
      </View>
      <Switch
        checked={props.checked}
        disabled={props.disabled ?? false}
        testID={props.testID}
        accessibilityLabel={props.title}
        onChange={(event) => props.onChange(event.checked)}
        class="shrink-0 disabled:opacity-60"
        trackClass="w-11 rounded-full bg-input p-0.5 transition-colors checked:bg-primary disabled:bg-input"
        thumbClass="size-5 rounded-full bg-white shadow-sm transition-transform checked:translate-x-5"
      />
    </View>
  );
}

export type StatusTone = "idle" | "busy" | "ok" | "err" | "info" | "warn";

export function StatusPill(props: { label: string; tone: StatusTone }) {
  const dotClass = () => {
    switch (props.tone) {
      case "ok":
        return "bg-success";
      case "busy":
      case "warn":
        return "bg-warning";
      case "err":
        return "bg-destructive";
      case "info":
        return "bg-info";
      default:
        return "bg-muted-foreground";
    }
  };
  const textClass = () => {
    switch (props.tone) {
      case "ok":
        return "text-success";
      case "busy":
      case "warn":
        return "text-warning";
      case "err":
        return "text-destructive";
      case "info":
        return "text-info";
      default:
        return "text-muted-foreground";
    }
  };
  return (
    <View class="flex-row items-center gap-2 rounded-full border border-border bg-card px-3 py-1.5">
      <View class={"h-2 w-2 rounded-full " + dotClass()} />
      <Text class={"text-xs font-medium " + textClass()}>{props.label}</Text>
    </View>
  );
}

export function Tag(props: { label: string; tone?: "neutral" | "ok" | "warn" | "err" | "info" }) {
  const cls = () => {
    switch (props.tone ?? "neutral") {
      case "ok":
        return "bg-success/15 text-success";
      case "warn":
        return "bg-warning/15 text-warning";
      case "err":
        return "bg-destructive/15 text-destructive";
      case "info":
        return "bg-info/15 text-info";
      default:
        return "bg-secondary text-muted-foreground";
    }
  };
  return (
    <View class={"items-center justify-center rounded-full px-2 py-0.5 " + cls()}>
      <Text class={"text-center text-[11px] font-medium " + cls().split(" ").slice(-1)[0]}>{props.label}</Text>
    </View>
  );
}

export function Empty(props: { title: string; detail?: string }) {
  return (
    <View class="items-center justify-center gap-2 rounded-xl border border-border bg-secondary/40 px-6 py-10">
      <Text class="text-sm font-medium text-muted-foreground">{props.title}</Text>
      <If when={!!props.detail}>
        <Text class="text-center text-xs leading-5 text-muted-foreground">{props.detail ?? ""}</Text>
      </If>
    </View>
  );
}

export function Divider() {
  return <View class="h-px w-full bg-border" />;
}

export function KeyValue(props: { label: string; value: string; mono?: boolean }) {
  return (
    <View class="flex-row items-center justify-between gap-4">
      <Text class="text-xs text-muted-foreground">{props.label}</Text>
      <Text class={"text-xs text-card-foreground " + (props.mono ? "font-mono" : "")}>{props.value}</Text>
    </View>
  );
}
