# NSH NAS visual and motion notes

The UI follows the blue/slate console language of the neighbouring `ssh-http-proxy-nsh` project: a fixed 218 pt sidebar with glyph tiles, a page title/subtitle header with a right-aligned status pill, white / navy rounded cards and compact self-styled controls over `nsh/base`. Colors come only from semantic tokens in `theme.json`; both light and dark appearances are checked.

## App icon

`icon.png` is an original 1024×1024 rounded blue gradient tile with two white drive bays and mint status indicators. The same asset is used as the packaged application icon and the tray/window logo; the tray icon is kept simple enough to read at 16–24 px.

## UI layer

`src/ui.tsx` owns the app's presentational primitives: `Card`, `SectionTitle`, `ActionButton`, `TextInput`, `ToggleRow`, `StatusPill`, `Tag`, `Empty`, `Divider`, `KeyValue` and `Field`. `ActionButton` wraps `nsh/base`'s `Button`, and inputs and switches keep the behavior of `nsh/base`. Navigation (`Sidebar` and `MobileNav`) uses `nsh/base`'s `Tabs` / `Tab` with one sliding `indicatorClass`; the directory browser uses `nsh`'s virtualized `List`.

## Motion inventory

| Change | Tool | Notes |
| --- | --- | --- |
| Sidebar / mobile destinations | One sliding `Tabs` indicator (`indicatorClass`), native spring | `base` selection background slides to the chosen tab; tile and text colors cross-fade with `transition-colors duration-150`. Reduced motion makes the indicator and color change instant. |
| Action button press | `active:scale-[0.97]` + tone `active:bg-*` wash, `transition-transform duration-150` | Soft settle with deepened wash, matching native controls; `nsh/base` `Button` disables natively. Reduced motion makes it instant. |
| Input focus | `nsh/base` input focus state | Standard focus behavior from the native control. |
| Background mode and startup switches | Track/thumb transitions | Existing `Switch` transition; checked state indicates the confirmed value. |
| Theme option selection | `nsh/base` `Button` with `selected` state; same `active:scale-[0.97]` + wash press as `ActionButton`, `transition-colors` on label | Three icon options drawn on `Canvas`; the selected option uses the primary fill. Reduced motion makes it instant. |
| LAN refresh | Text and log update | `上次刷新 HH:mm:ss` and a log row update immediately; results arrive through the existing device list. |
| Share directory “打开” | System file manager | Calls the native `Nas.openFolder` command; Explorer opens at the chosen folder. Failure is written to the log. |
| Log console | Inner `Scroll` and text selection | The log card fills the remaining page height; text selection uses the primary color and stops auto-scroll while selected. |
| FTPS switch and certificate summary | Existing switch track/thumb transition; tag and certificate panel update in place | Enabling shows the fingerprint and certificate path, disabling hides them; the row does not move. There is no extra entrance animation; reduced motion keeps the existing instant state change. |
| SMB temporary account | Existing switch track/thumb transition; credential card and status tag update in place | Enabling shows the generated username/password and copy actions; disabling removes the card. Guards explain why the switch is disabled when SMB is off or the app is not elevated. There is no extra entrance animation. |
| Android share directory browser | Existing page content swaps between share list and directory browser; folder rows and `上一级` update the current path in place | State changes are instant with the existing `ActionButton` pressed opacity; there is no entrance animation, so reduced motion shows the same result. Permission status updates after returning from Android settings. |
| Android settings startup notice | Desktop-only startup toggles are replaced by a static platform notice | Platform is fixed for the session, so there is no transition to animate; Windows keeps its existing switch and tray behavior. |

No animation is required to understand state, and no continuous motion is used.
