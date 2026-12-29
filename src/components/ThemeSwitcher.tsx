import { Canvas, token, Text, View } from "nsh";
import { Button } from "nsh/base";
import { chooseTheme, themeMode, type ThemeMode } from "../theme";

const options: { value: ThemeMode; label: string; description: string }[] = [
  {
    value: "system",
    label: "跟随系统",
    description: "跟随系统外观；系统切换深浅色时自动更新。",
  },
  {
    value: "light",
    label: "浅色",
    description: "固定使用浅色外观。",
  },
  {
    value: "dark",
    label: "深色",
    description: "固定使用深色外观。",
  },
];

function paintThemeIcon(cx: any, kind: ThemeMode, color: string) {
  cx.save();
  cx.strokeStyle = color;
  cx.fillStyle = color;
  cx.lineWidth = 1.7;
  cx.lineCap = "round";
  cx.lineJoin = "round";

  if (kind === "light") {
    cx.beginPath();
    cx.arc(12, 12, 3.1, 0, Math.PI * 2);
    cx.fill();
    for (let i = 0; i < 8; i++) {
      const angle = (Math.PI * i) / 4;
      cx.beginPath();
      cx.moveTo(12 + Math.cos(angle) * 5.4, 12 + Math.sin(angle) * 5.4);
      cx.lineTo(12 + Math.cos(angle) * 8.1, 12 + Math.sin(angle) * 8.1);
      cx.stroke();
    }
  } else if (kind === "dark") {
    cx.beginPath();
    cx.arc(12, 12, 6.7, 0, Math.PI * 2);
    cx.fill();
    cx.globalCompositeOperation = "destination-out";
    cx.beginPath();
    cx.arc(15.3, 9.1, 5.9, 0, Math.PI * 2);
    cx.fill();
  } else {
    cx.beginPath();
    cx.arc(12, 12, 6.8, 0, Math.PI * 2);
    cx.stroke();
    cx.beginPath();
    cx.arc(12, 12, 5.1, Math.PI / 2, Math.PI * 1.5);
    cx.closePath();
    cx.fill();
  }
  cx.restore();
}

function ThemeIcon(props: { kind: ThemeMode; color: () => string }) {
  return (
    <Canvas
      style={{ width: 24, height: 24 }}
      draw={(cx) => paintThemeIcon(cx, props.kind, props.color())}
    />
  );
}

function ThemeOption(props: { option: (typeof options)[number] }) {
  const active = () => themeMode() === props.option.value;
  const iconColor = () => (active() ? token("primary-foreground") : token("card-foreground"));
  return (
    <Button
      selected={active()}
      accessibilityLabel={props.option.label}
      testID={"theme-" + props.option.value}
      onPress={() => chooseTheme(props.option.value)}
      class={
        "flex-1 items-center gap-2 rounded-xl border px-2 py-3 transition-transform duration-150 active:scale-[0.97] motion-reduce:active:scale-100 motion-reduce:transition-none " +
        (active()
          ? "border-primary bg-primary active:bg-primary/90"
          : "border-border bg-secondary/35 active:bg-secondary/70")
      }
    >
      <ThemeIcon kind={props.option.value} color={iconColor} />
      <Text
        class={
          "text-xs font-medium transition-colors duration-150 motion-reduce:transition-none " +
          (active() ? "text-primary-foreground" : "text-card-foreground")
        }
      >
        {props.option.label}
      </Text>
    </Button>
  );
}

export function ThemeSwitcher() {
  const description = () =>
    options.find((option) => option.value === themeMode())?.description ?? options[0].description;
  return (
    <View class="gap-3">
      <View class="flex-row gap-2.5">
        <Each of={options} key={(option) => option.value}>
          {(option) => <ThemeOption option={option()} />}
        </Each>
      </View>
      <View class="flex-row items-center gap-2 rounded-lg bg-secondary/35 px-3 py-2">
        <View class="h-1.5 w-1.5 rounded-full bg-primary" />
        <Text class="flex-1 text-[11px] leading-4 text-muted-foreground" testID="theme-description">
          {description()}
        </Text>
      </View>
    </View>
  );
}
