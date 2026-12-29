import {
  Clipboard,
  computed,
  effect,
  Image,
  List,
  mount,
  platform,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type ScrollRef,
  type ViewRef,
} from "nsh";
import { Application, Tray, Window, type WindowRef } from "nsh/desktop";
import { AlertDialog, Tab, Tabs } from "nsh/base";
import logo from "./icon.png";
import {
  nas,
  type AndroidDirectoryJs,
  type AndroidStorageStatusJs,
  type ConfigJs,
  type EventJs,
  type FtpsInfoJs,
  type IfaceJs,
  type SmbStatusJs,
  type ZtStatusJs,
} from "./src/nas-client";
import { ThemeSwitcher } from "./src/components/ThemeSwitcher";
import { RemoteLogin } from "./src/remote-login";
import type { RemoteConnection } from "./src/remote-nas-client";
import { restoreTheme } from "./src/theme";
import {
  ActionButton,
  Card,
  Divider,
  Empty,
  Field,
  KeyValue,
  SectionTitle,
  StatusPill,
  Tag,
  TextInput,
  ToggleRow,
  type StatusTone,
} from "./src/ui";

const DISCOVERY_REFRESH_MS = 10_000;

type TabKey = "overview" | "shares" | "network" | "security" | "logs" | "settings";

const tabs: { key: TabKey; label: string; glyph: string; title: string; subtitle: string }[] = [
  {
    key: "overview",
    label: "概览",
    glyph: "▦",
    title: "服务总览",
    subtitle: "NSH NAS 局域网与虚拟网文件共享状态与控制",
  },
  {
    key: "shares",
    label: "分享目录",
    glyph: "▤",
    title: "分享目录",
    subtitle: "管理 FTP 与 SMB 共用的文件夹和实例参数",
  },
  {
    key: "network",
    label: "网络",
    glyph: "⇄",
    title: "网络与发现",
    subtitle: "ZeroTier 虚拟网、局域网设备发现与网络接口",
  },
  {
    key: "security",
    label: "安全",
    glyph: "◇",
    title: "访问安全",
    subtitle: "FTP 访问凭据、FTPS 加密与 SMB 权限说明",
  },
  {
    key: "logs",
    label: "日志",
    glyph: "≡",
    title: "运行日志",
    subtitle: "服务状态与错误实时记录",
  },
  {
    key: "settings",
    label: "设置",
    glyph: "⚙",
    title: "设置",
    subtitle: "外观、后台任务模式与 Windows 登录启动",
  },
];

interface Device {
  name: string;
  detail: string;
  isSelf: boolean;
}

function formatClock(timestamp: number): string {
  const date = new Date(timestamp);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function formatFingerprint(fingerprint: string): string {
  const bytes = fingerprint.split(":").filter(Boolean);
  if (bytes.length === 0) return "正在生成证书指纹…";
  const lines: string[] = [];
  for (let i = 0; i < bytes.length; i += 16) {
    lines.push(bytes.slice(i, i + 16).join(":"));
  }
  return lines.join("\n");
}

function Metric(props: { label: string; value: string; mono?: boolean }) {
  return (
    <View class="flex-1 gap-1 rounded-xl border border-border bg-secondary/40 px-3 py-2.5" style={{ minWidth: 112 }}>
      <Text class="text-[11px] text-muted-foreground">{props.label}</Text>
      <Text class={"text-base font-semibold text-card-foreground " + (props.mono ? "font-mono" : "")}>
        {props.value}
      </Text>
    </View>
  );
}

function App() {
  const isAndroid = platform.os === "android";
  const isWeb = platform.os === "web";
  const cfg = signal<ConfigJs>(nas.config());
  const ftpOn = signal(cfg().ftpEnabled);
  const mdnsOn = signal(cfg().mdnsEnabled);
  const tab = signal<TabKey>("overview");
  const primaryIp = signal(nas.primaryIp());
  const interfaces = signal<IfaceJs[]>(nas.interfaces());
  const devices = signal<Device[]>([]);
  const logs = signal<string[]>([]);
  const shareDirs = signal<string[]>(cfg().shareDirs);
  const username = signal(cfg().username);
  const password = signal(cfg().password);
  const picking = signal(false);
  const androidStorage = signal<AndroidStorageStatusJs>(nas.androidStorageStatus());
  const dirPickerOpen = signal(false);
  const dirPickerMode = signal<"share" | "web">("share");
  const dirSource = signal<"android" | "remote">("android");
  const dirListing = signal<AndroidDirectoryJs | null>(null);
  const dirBusy = signal(false);
  const dirError = signal("");
  let awaitingAndroidGrant = false;
  let dirReqSeq = 0;
  const ztInput = signal(cfg().ztNetworkId);
  const ztStatus = signal<ZtStatusJs>(nas.ztStatus());
  const smbStatus = signal<SmbStatusJs>(nas.smbStatus());
  const smbOn = signal(cfg().smbEnabled);
  const smbPort = signal(cfg().smbPort);
  const smbTempOn = signal(cfg().smbTempAccount);
  const webdavOn = signal(cfg().webdavEnabled);
  const webdavPort = signal(cfg().webdavPort);
  const adminOn = signal(cfg().adminEnabled);
  const adminPort = signal(cfg().adminPort);
  const adminUrl = signal(nas.adminUrl());
  const ftpsOn = signal(cfg().ftpsEnabled);
  const ftpsInfo = signal<FtpsInfoJs>(nas.ftpsInfo());
  const backgroundMode = signal(cfg().backgroundMode);
  const lastDiscoveryRefresh = signal(0);
  const autoStart = signal(false);
  const autoStartReady = signal(false);
  const autoStartBusy = signal(false);
  const autoStartError = signal("");
  const selectedLogText = signal("");
  const logsCopied = signal(false);
  const smbUserspace = () => isAndroid || smbStatus().userspace;
  let mainWindow: WindowRef | null = null;
  let logSelectRef: ViewRef | null = null;
  let logScrollRef: ScrollRef | null = null;

  const compact = computed(() => windowSize().width < 860);
  const currentPage = computed(() => tabs.find((item) => item.key === tab()) ?? tabs[0]);
  const activeServiceNames = computed(() => {
    const names: string[] = [];
    if (ftpOn()) names.push(ftpsOn() ? "FTPS" : "FTP");
    if (mdnsOn()) names.push("mDNS");
    if (smbOn()) names.push("SMB");
    if (ztStatus().online) names.push("ZeroTier");
    return names;
  });
  const serviceCount = () => activeServiceNames().length;
  const statusLabel = () => (serviceCount() > 0 ? `${serviceCount()} 项服务运行中` : "等待开启服务");
  const shortStatusLabel = () => (serviceCount() > 0 ? `${serviceCount()} 项运行` : "待机");
  const statusTone = (): StatusTone => (serviceCount() > 0 ? "ok" : "idle");

  // 恢复外观偏好（跟随系统 / 浅色 / 深色）。
  void restoreTheme();

  // 恢复服务状态（按配置启动 FTP / mDNS / ZeroTier）。
  try {
    nas.restore();
    const restoredSmb = nas.smbStatus();
    smbStatus.set(restoredSmb);
    if (restoredSmb.userspace) smbOn.set(restoredSmb.serviceRunning);
  } catch (e) {
    logs.update((l) => [...l, `恢复服务失败: ${String(e)}`].slice(-100));
  }

  // 应用在无可见主窗口时仍需存活：后台模式依靠托盘恢复，真正退出只走 Application.quit。
  // Web 远程管理运行于浏览器，无桌面窗口/托盘/登录启动概念，跳过桌面专属 API。
  if (!isWeb) Application.setQuitMode("explicit");

  const showMainWindow = () => {
    const win = mainWindow ?? Window.get("main");
    if (win) {
      win.show();
      win.focus();
    }
  };

  // 再次启动应用时由系统转发 reopen；后台隐藏或已关闭主窗口时重新显示。
  if (!isWeb) Application.on("reopen", showMainWindow);
  // 退出时回收本次会话的 SMB 临时账号与目录授权；强退后的残留由下次启动清理。
  Application.on("quit", () => {
    nas.cleanupSmbAccountOnQuit();
  });

  // 后台任务模式：显示托盘入口，关闭主窗口只隐藏而不停止共享服务。
  effect(() => {
    if (isAndroid || isWeb) return;
    if (!backgroundMode()) {
      Tray.set(null);
      return;
    }
    Tray.set({
      icon: logo,
      tooltip: "NSH NAS · 后台任务运行中",
      onClick: () => showMainWindow(),
      menu: [
        { label: "显示主窗口", onSelect: () => showMainWindow() },
        { type: "separator" },
        { label: "退出 NSH NAS", onSelect: () => Application.quit() },
      ],
    });
    return () => Tray.set(null);
  });

  // 开机自启以 Windows 实际状态为准，不把过期副本写回系统。
  effect(() => {
    if (isAndroid || isWeb) return;
    let active = true;
    void Application.launchAtLogin()
      .then((enabled) => {
        if (active) {
          autoStart.set(enabled);
          autoStartReady.set(true);
        }
      })
      .catch((e) => {
        if (active) {
          autoStartError.set(`读取开机自启状态失败: ${String(e)}`);
          autoStartReady.set(true);
        }
      });
    return () => {
      active = false;
    };
  });

  // 轮询后台事件，更新 UI（根组件存活于整个应用，定时器无需清理）。
  setInterval(() => {
    let events: EventJs[] = [];
    try {
      events = nas.pollEvents();
    } catch {
      return;
    }
    for (const ev of events) {
      switch (ev.kind) {
        case "ftp":
          ftpOn.set(ev.on);
          break;
        case "webdav":
          webdavOn.set(ev.on);
          break;
        case "mdns":
          mdnsOn.set(ev.on);
          break;
        case "device":
          devices.update((list) => {
            const next = list.filter((d) => d.name !== ev.text);
            return [...next, { name: ev.text, detail: ev.detail, isSelf: ev.isSelf }];
          });
          break;
        case "lost":
          devices.update((list) => list.filter((d) => d.name !== ev.text));
          break;
        case "log":
        case "error":
          logs.update((l) => [...l, ev.text].slice(-100));
          break;
      }
    }
    ztStatus.set(nas.ztStatus());
    const status = nas.smbStatus();
    smbStatus.set(status);
    if (status.userspace) smbOn.set(status.serviceRunning);
    // 本机 IP / 网卡可能运行期变化（DHCP、切换网络），也需定期刷新；
    // 远程端首次 poll 完成后这里拿到的是 A 机真实地址，访问信息不会再留空。
    try {
      primaryIp.set(nas.primaryIp());
      interfaces.set(nas.interfaces());
    } catch {
      // 读取失败时保留当前显示。
    }
    // 远程管理改的是同一个 ServiceManager，本地事件流不保证收到配置变更；
    // 定时比对 config() 指纹，变化即刷新本机派生状态（延迟 ≤300ms）。
    try {
      const current = nas.config();
      const snapshot = JSON.stringify(current);
      if (snapshot !== lastConfigSnapshot) {
        lastConfigSnapshot = snapshot;
        syncFromConfig();
      }
    } catch {
      // 配置读取失败时保留当前显示。
    }
  }, 300);

  // mDNS 持续监听；每 10 秒主动重新查询一次，加速新设备或改名设备的出现。
  setInterval(() => {
    if (!mdnsOn()) return;
    try {
      nas.refreshDiscovery();
      lastDiscoveryRefresh.set(Date.now());
    } catch (e) {
      logs.update((l) => [...l, `自动刷新局域网失败: ${String(e)}`].slice(-100));
    }
  }, DISCOVERY_REFRESH_MS);

  // 日志页可见且没有正在选取文本时，跟随新日志滚动到底部。
  effect(() => {
    if (tab() === "logs" && selectedLogText() === "" && logs().length > 0) {
      setTimeout(() => logScrollRef?.scrollTo({ y: 10_000_000, animated: false }), 16);
    }
  });

  const refreshLan = () => {
    if (!mdnsOn()) return;
    try {
      nas.refreshDiscovery();
      lastDiscoveryRefresh.set(Date.now());
      logs.update((l) => [...l, "已手动刷新局域网设备"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `刷新局域网失败: ${String(e)}`].slice(-100));
    }
  };

  const copyLogs = async () => {
    if (logs().length === 0) return;
    const text = logs()
      .map((line, index) => `${String(index + 1).padStart(2, "0")}  ${line}`)
      .join("\n");
    try {
      const result = await Clipboard.writeText(text);
      if (result === "failed") throw new Error("系统剪贴板拒绝写入");
      logsCopied.set(true);
      setTimeout(() => logsCopied.set(false), 1600);
    } catch (e) {
      logs.update((l) => [...l, `复制日志失败: ${String(e)}`].slice(-100));
    }
  };

  const openShareFolder = (path: string) => {
    try {
      nas.openFolder(path);
      logs.update((l) => [...l, `已打开分享目录: ${path}`].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `打开分享目录失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleBackgroundMode = (checked: boolean) => {
    try {
      nas.setBackgroundMode(checked);
      backgroundMode.set(checked);
      logs.update((l) => [...l, checked ? "后台任务模式已开启：关闭窗口后将隐藏到托盘" : "后台任务模式已关闭"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `后台任务模式保存失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleAutoStart = async (checked: boolean) => {
    if (autoStartBusy()) return;
    autoStartBusy.set(true);
    autoStartError.set("");
    try {
      await Application.setLaunchAtLogin(checked);
      const actual = await Application.launchAtLogin();
      autoStart.set(actual);
      if (checked && !actual) {
        autoStartError.set("系统尚未启用此启动项，请在“任务管理器 → 启动应用”中允许 NSH NAS。");
      } else if (actual !== checked) {
        autoStartError.set("Windows 的开机自启状态未改变，请检查系统启动项设置。");
      } else {
        logs.update((l) => [...l, actual ? "已开启开机自启" : "已关闭开机自启"].slice(-100));
      }
    } catch (e) {
      autoStartError.set(`开机自启设置失败: ${String(e)}`);
      try {
        autoStart.set(await Application.launchAtLogin());
      } catch {
        // 保留原状态，避免把未知状态误显示为开启。
      }
    } finally {
      autoStartBusy.set(false);
    }
  };

  const handleClosePress = () => {
    if (backgroundMode() && !isAndroid) {
      const win = mainWindow ?? Window.get("main");
      if (win) {
        win.hide();
        logs.update((l) => [...l, "主窗口已隐藏到托盘，后台任务继续运行"].slice(-100));
        return;
      }
    }
    Application.quit();
  };

  // FTP 正在运行时改配置后重启，使密码/目录立即生效。
  const restartFtpIfRunning = () => {
    if (ftpOn()) {
      try {
        nas.setFtp(false);
        nas.setFtp(true);
      } catch (e) {
        logs.update((l) => [...l, `重启 FTP 失败: ${String(e)}`].slice(-100));
      }
    }
  };

  const toggleFtp = (checked: boolean) => {
    try {
      nas.setFtp(checked);
      ftpOn.set(checked);
    } catch (e) {
      logs.update((l) => [...l, `FTP 切换失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleWebdav = (checked: boolean) => {
    try {
      nas.setWebdav(checked);
      webdavOn.set(checked);
      logs.update((l) => [...l, checked ? "WebDAV 服务已开启" : "WebDAV 服务已关闭"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `WebDAV 切换失败: ${String(e)}`].slice(-100));
    }
  };

  const saveWebdavPort = () => {
    try {
      nas.setWebdavPort(webdavPort());
      logs.update((l) => [...l, `WebDAV 端口已设为 ${webdavPort()}`].slice(-100));
    } catch (e) {
      webdavPort.set(cfg().webdavPort);
      logs.update((l) => [...l, `WebDAV 端口设置失败: ${String(e)}`].slice(-100));
    }
  };

  const saveSmbPort = () => {
    const previous = cfg().smbPort;
    try {
      nas.setSmbPort(smbPort());
      smbPort.set(nas.config().smbPort);
      smbStatus.set(nas.smbStatus());
      logs.update((l) => [...l, `SMB 端口已设为 ${smbPort()}${smbOn() ? "，服务已重启" : ""}`].slice(-100));
    } catch (e) {
      smbPort.set(previous);
      logs.update((l) => [...l, `SMB 端口设置失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleAdmin = (checked: boolean) => {
    try {
      nas.setAdmin(checked);
      adminOn.set(checked);
      adminUrl.set(nas.adminUrl());
      logs.update((l) => [...l, checked ? "远程管理已开启" : "远程管理已关闭"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `远程管理切换失败: ${String(e)}`].slice(-100));
    }
  };

  const saveAdminPort = () => {
    try {
      nas.setAdminPort(adminPort());
      adminUrl.set(nas.adminUrl());
      logs.update((l) => [...l, `远程管理端口已设为 ${adminPort()}`].slice(-100));
    } catch (e) {
      adminPort.set(cfg().adminPort);
      logs.update((l) => [...l, `远程管理端口设置失败: ${String(e)}`].slice(-100));
    }
  };

  const importWebInterface = async () => {
    if (androidStorage().supported) {
      openDirectoryPicker("web");
      return;
    }
    if (picking()) return;
    picking.set(true);
    try {
      const paths = await nas.pickFolder();
      if (paths.length === 0) return;
      const count = nas.importWebDir(paths[0]);
      logs.update((l) => [...l, `已导入 Web 管理界面（${count} 个文件），立即生效`].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `导入 Web 界面失败: ${String(e)}`].slice(-100));
    } finally {
      picking.set(false);
    }
  };

  const toggleMdns = (checked: boolean) => {
    try {
      nas.setMdns(checked);
      mdnsOn.set(checked);
    } catch (e) {
      logs.update((l) => [...l, `mDNS 切换失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleFtps = (checked: boolean) => {
    try {
      nas.setFtps(checked);
      ftpsOn.set(checked);
      ftpsInfo.set(nas.ftpsInfo());
      restartFtpIfRunning();
      ftpsInfo.set(nas.ftpsInfo());
      logs.update((l) =>
        [...l, checked ? "FTPS 已开启：FTP 连接必须使用显式 TLS" : "FTPS 已关闭：FTP 恢复明文传输"].slice(-100),
      );
    } catch (e) {
      try {
        ftpsOn.set(nas.config().ftpsEnabled);
        ftpsInfo.set(nas.ftpsInfo());
      } catch {
        // 配置读取失败时保留原状态，具体错误写入日志。
      }
      logs.update((l) => [...l, `FTPS 切换失败: ${String(e)}`].slice(-100));
    }
  };

  const loadDirectory = async (path: string) => {
    const seq = ++dirReqSeq;
    dirBusy.set(true);
    dirError.set("");
    try {
      const listing =
        dirSource() === "android"
          ? nas.listAndroidDirectories(path)
          : await nas.listDirAsync(path);
      if (seq === dirReqSeq) dirListing.set(listing);
    } catch (e) {
      if (seq === dirReqSeq) {
        dirError.set(String(e));
        logs.update((l) => [...l, `读取目录失败: ${String(e)}`].slice(-100));
      }
    } finally {
      if (seq === dirReqSeq) dirBusy.set(false);
    }
  };

  const requestAndroidStorage = () => {
    awaitingAndroidGrant = true;
    try {
      nas.openAndroidStorageSettings();
      logs.update((l) => [...l, "请在系统设置中允许 NSH NAS 的“所有文件访问”权限"].slice(-100));
    } catch (e) {
      awaitingAndroidGrant = false;
      dirError.set(String(e));
      logs.update((l) => [...l, `打开存储权限设置失败: ${String(e)}`].slice(-100));
    }
  };

  const openDirectoryPicker = (mode: "share" | "web" = "share") => {
    dirReqSeq++;
    dirPickerMode.set(mode);
    dirSource.set(isAndroid ? "android" : "remote");
    dirListing.set(null);
    dirError.set("");
    dirPickerOpen.set(true);
    if (dirSource() === "android" && !androidStorage().granted) {
      requestAndroidStorage();
    } else {
      void loadDirectory("");
    }
  };

  const closeDirectoryPicker = () => {
    dirReqSeq++;
    awaitingAndroidGrant = false;
    dirPickerOpen.set(false);
    dirListing.set(null);
    dirError.set("");
  };

    const confirmDirectory = () => {
    const listing = dirListing();
    if (!listing || !listing.path || dirBusy()) return;
    try {
      if (dirPickerMode() === "web") {
        const count = nas.importWebDir(listing.path);
        logs.update((l) => [...l, `已导入 Web 管理界面（${count} 个文件），立即生效`].slice(-100));
      } else {
        nas.addShareDir(listing.path);
        const currentDirs = shareDirs();
        if (!currentDirs.includes(listing.path)) shareDirs.set([...currentDirs, listing.path]);
        logs.update((l) => [...l, `已添加分享目录: ${listing.path}`].slice(-100));
      }
      closeDirectoryPicker();
    } catch (e) {
      dirError.set(String(e));
      logs.update((l) => [...l, `${dirPickerMode() === "web" ? "导入界面" : "添加目录"}失败: ${String(e)}`].slice(-100));
    }
  };

  setInterval(() => {
    if (!androidStorage().supported) return;
    try {
      const next = nas.androidStorageStatus();
      const currentVolumes = androidStorage().volumes.map((v) => v.path).join("|");
      const nextVolumes = next.volumes.map((v) => v.path).join("|");
      if (
        next.granted !== androidStorage().granted ||
        next.detail !== androidStorage().detail ||
        nextVolumes !== currentVolumes
      ) {
        androidStorage.set(next);
      }
      if (next.granted && awaitingAndroidGrant && dirPickerOpen() && dirSource() === "android") {
        awaitingAndroidGrant = false;
        void loadDirectory("");
      }
    } catch {
      // Native status failures are reflected in the permission card instead of interrupting the UI timer.
    }
  }, 800);

  const addShareDir = async () => {
    // Android 本机与远程管理都通过内置目录浏览器选目录；桌面本机用系统文件夹对话框。
    if (isWeb || androidStorage().supported) {
      if (!isWeb) {
        try {
          androidStorage.set(nas.androidStorageStatus());
        } catch (e) {
          dirError.set(String(e));
        }
      }
      openDirectoryPicker();
      return;
    }
    if (picking()) return;
    picking.set(true);
    try {
      const paths = await nas.pickFolder();
      for (const p of paths) {
        nas.addShareDir(p);
      }
      if (paths.length > 0) {
        shareDirs.set(nas.config().shareDirs);
        logs.update((l) => [...l, `已添加 ${paths.length} 个分享目录`].slice(-100));
      }
    } catch (e) {
      logs.update((l) => [...l, `添加目录失败: ${String(e)}`].slice(-100));
    } finally {
      picking.set(false);
    }
  };

  const removeShareDir = (path: string) => {
    try {
      nas.removeShareDir(path);
      shareDirs.set(nas.config().shareDirs);
    } catch (e) {
      logs.update((l) => [...l, `删除目录失败: ${String(e)}`].slice(-100));
    }
  };

  const savePassword = () => {
    try {
      nas.setPassword(username(), password());
      const msg = username() ? "访问密码已设置" : "已切换为匿名访问";
      logs.update((l) =>
        [...l, msg, "已自动重启正在运行的协议服务（FTP / WebDAV / SMB / 远程管理）以使用新凭据"].slice(-100),
      );
    } catch (e) {
      logs.update((l) => [...l, `保存密码失败: ${String(e)}`].slice(-100));
    }
  };

  const applyZtNetwork = () => {
    try {
      nas.setZtNetwork(ztInput());
      ztStatus.set(nas.ztStatus());
      logs.update((l) => [...l, ztInput().trim() ? "ZeroTier 网络已更新" : "已离开 ZeroTier 网络"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `ZeroTier 设置失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleSmb = async (checked: boolean) => {
    if (checked && isAndroid && (!username().trim() || !password())) {
      const res = await AlertDialog.show({
        title: "需要 SMB 访问凭据",
        description: "Android 用户态 SMB 需要用户名和密码。请先在“安全”页设置访问用户名和密码，再开启 SMB。",
        actions: [
          { id: "settings", label: "去设置", role: "default" },
          { id: "cancel", label: "取消", role: "cancel" },
        ],
      });
      if (res.action === "settings") tab.set("security");
      return;
    }
    if (checked && !smbUserspace() && !smbStatus().admin) {
      // Windows 无法原地提权：弹确认框，用户同意后通过 UAC 以管理员身份重启应用。
      const res = await AlertDialog.show({
        title: "需要管理员权限",
        description: "创建 SMB 共享需要管理员权限。点击“确定”后将弹出系统授权并重启本应用，重启后自动开启 SMB 共享。",
        actions: [
          { id: "ok", label: "确定并提权", role: "default" },
          { id: "cancel", label: "取消", role: "cancel" },
        ],
      });
      if (res.action !== "ok") {
        return;
      }
      try {
        nas.elevateAndEnableSmb();
        logs.update((l) => [...l, "正在请求管理员权限并重启…"].slice(-100));
        // 新管理员进程已启动，旧进程优雅退出，释放窗口与资源。
        Application.quit();
      } catch (e) {
        logs.update((l) => [...l, `提权失败: ${String(e)}`].slice(-100));
      }
      return;
    }
    try {
      nas.setSmb(checked);
      smbOn.set(checked);
      smbStatus.set(nas.smbStatus());
      smbTempOn.set(nas.config().smbTempAccount);
      logs.update((l) => [...l, checked ? "SMB 共享已开启" : "SMB 共享已关闭"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `SMB 操作失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleSmbTempAccount = (checked: boolean) => {
    try {
      nas.setSmbTempAccount(checked);
      smbTempOn.set(checked);
      smbStatus.set(nas.smbStatus());
      logs.update((l) =>
        [
          ...l,
          checked
            ? "SMB 临时专用账号已启用，退出应用时自动清理"
            : "SMB 临时专用账号已清理",
        ].slice(-100),
      );
    } catch (e) {
      try {
        smbTempOn.set(nas.config().smbTempAccount);
        smbStatus.set(nas.smbStatus());
      } catch {
        // 保留当前显示，具体错误写入运行日志。
      }
      logs.update((l) => [...l, `SMB 临时账号操作失败: ${String(e)}`].slice(-100));
    }
  };

  const copySmbCredential = async (value: string, label: string) => {
    try {
      const result = await Clipboard.writeText(value);
      if (result === "failed") throw new Error("系统剪贴板拒绝写入");
      logs.update((l) => [...l, `已复制 SMB 临时账号${label}`].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `复制 SMB 临时账号${label}失败: ${String(e)}`].slice(-100));
    }
  };

  // 上一次已同步到 UI 的配置快照指纹（非响应式，仅用于检测变化）。
  // 本机与远程管理共用同一个 ServiceManager，远程改配置会直接改 A 机内存与磁盘配置，
  // 但 native 不发布“配置已变更”事件，故由本机定时比对 config() 感知并刷新派生状态。
  let lastConfigSnapshot = JSON.stringify(cfg());

  const syncFromConfig = () => {
    let next: ConfigJs;
    try {
      next = nas.config();
    } catch {
      return;
    }
    const prev = cfg();
    // 可编辑输入框：仅在用户未改动（与上次同步值一致）时才覆盖，避免打字被打断。
    if (webdavPort() === prev.webdavPort) webdavPort.set(next.webdavPort);
    if (smbPort() === prev.smbPort) smbPort.set(next.smbPort);
    if (adminPort() === prev.adminPort) adminPort.set(next.adminPort);
    if (ztInput() === prev.ztNetworkId) ztInput.set(next.ztNetworkId);
    if (username() === prev.username) username.set(next.username);
    if (password() === prev.password) password.set(next.password);
    // 开关、目录与状态类直接同步。
    shareDirs.set(next.shareDirs);
    ftpOn.set(next.ftpEnabled);
    webdavOn.set(next.webdavEnabled);
    mdnsOn.set(next.mdnsEnabled);
    if (!smbUserspace()) smbOn.set(next.smbEnabled);
    smbTempOn.set(next.smbTempAccount);
    ftpsOn.set(next.ftpsEnabled);
    backgroundMode.set(next.backgroundMode);
    adminOn.set(next.adminEnabled);
    cfg.set(next);
    try {
      ftpsInfo.set(nas.ftpsInfo());
      adminUrl.set(nas.adminUrl());
    } catch {
      // 只读辅助信息获取失败时保留当前显示。
    }
  };

  const dirName = (p: string) => {
    const parts = p.replace(/\\/g, "/").split("/").filter(Boolean);
    return parts[parts.length - 1] ?? p;
  };

  function NavItem(props: { item: (typeof tabs)[number] }) {
    const active = () => tab() === props.item.key;
    return (
      <Tab
        selected={active()}
        accessibilityLabel={props.item.label}
        testID={"tab-" + props.item.key}
        onPress={() => tab.set(props.item.key)}
        class="group flex-row items-center gap-3 rounded-xl px-3 py-2.5"
      >
        <View class="h-7 w-7 items-center justify-center rounded-lg bg-secondary transition-colors duration-150 motion-reduce:transition-none group-selected:bg-primary">
          <Text class="text-sm font-semibold text-muted-foreground transition-colors duration-150 motion-reduce:transition-none group-selected:text-primary-foreground">
            {props.item.glyph}
          </Text>
        </View>
        <Text class="text-sm text-sidebar-foreground transition-colors duration-150 motion-reduce:transition-none group-selected:font-semibold group-selected:text-accent-foreground">
          {props.item.label}
        </Text>
      </Tab>
    );
  }

  function Sidebar() {
    return (
      <View class="gap-5 border-r border-sidebar-border bg-sidebar px-4 py-5" style={{ width: 218 }}>
        <View class="flex-row items-center gap-3">
          <Image src={logo} style={{ width: 38, height: 38, borderRadius: 11 }} />
          <View class="gap-0.5">
            <Text class="text-base font-bold text-sidebar-foreground">NSH NAS</Text>
            <Text class="text-[10px] font-semibold tracking-widest text-muted-foreground">NETWORK STORAGE</Text>
          </View>
        </View>
        <Tabs
          orientation="vertical"
          accessibilityLabel="主导航"
          indicatorClass="inset-x-0 rounded-xl bg-accent"
          class="gap-1.5"
        >
          {tabs.map((item) => (
            <NavItem item={item} />
          ))}
        </Tabs>
        <View class="flex-1" />
        <View class="gap-2 rounded-2xl border border-sidebar-border bg-card p-3">
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-[11px] font-medium text-muted-foreground">当前状态</Text>
            <View class={"h-2 w-2 rounded-full " + (serviceCount() > 0 ? "bg-success" : "bg-muted-foreground")} />
          </View>
          <Text class="text-sm font-semibold text-card-foreground">
            {serviceCount() > 0 ? "服务运行中" : "待机"}
          </Text>
          <Text class="text-[11px] leading-4 text-muted-foreground">
            {serviceCount() > 0 ? activeServiceNames().join(" · ") : "尚未开启共享服务"}
          </Text>
          <View class="h-px w-full bg-border" />
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-[10px] text-muted-foreground">Native Shell</Text>
            <Text class="text-[10px] font-mono text-muted-foreground">1.0.0</Text>
          </View>
        </View>
      </View>
    );
  }

  function Header() {
    return (
      <View class="border-b border-border bg-background px-4 py-3 md:px-6">
        <If
          when={compact()}
          else={
            <View class="flex-row items-center justify-between gap-4">
              <View class="flex-1 gap-1">
                <Text class="text-xl font-bold text-foreground">{currentPage().title}</Text>
                <Text class="text-xs text-muted-foreground">{currentPage().subtitle}</Text>
              </View>
              <View class="flex-row items-center gap-2.5">
                <ActionButton label="刷新局域网" small disabled={!mdnsOn()} onPress={refreshLan} testID="refresh-lan" />
                <StatusPill label={statusLabel()} tone={statusTone()} />
              </View>
            </View>
          }
        >
          <View class="flex-row items-center justify-between gap-3">
            <View class="flex-row items-center gap-2.5">
              <Image src={logo} style={{ width: 30, height: 30, borderRadius: 9 }} />
              <View class="gap-0.5">
                <Text class="text-base font-bold text-foreground">NSH NAS</Text>
                <Text class="text-[11px] text-muted-foreground">{currentPage().title}</Text>
              </View>
            </View>
            <View class="flex-row items-center gap-2">
              <ActionButton label="刷新局域网" small disabled={!mdnsOn()} onPress={refreshLan} testID="refresh-lan" />
              <StatusPill label={shortStatusLabel()} tone={statusTone()} />
            </View>
          </View>
        </If>
      </View>
    );
  }

  function MobileNav() {
    return (
      <Tabs
        orientation="horizontal"
        accessibilityLabel="主导航"
        indicatorClass="inset-y-0 rounded-lg bg-accent"
        class="flex-row gap-1 border-b border-border bg-background px-3 py-2"
      >
        {tabs.map((item) => {
          const active = () => tab() === item.key;
          return (
            <Tab
              selected={active()}
              accessibilityLabel={item.label}
              testID={"tab-" + item.key}
              onPress={() => tab.set(item.key)}
              class="group flex-1 items-center gap-0.5 rounded-lg py-1.5"
            >
              <Text class="text-sm text-muted-foreground transition-colors duration-150 motion-reduce:transition-none group-selected:text-accent-foreground">
                {item.glyph}
              </Text>
              <Text class="text-[10px] text-muted-foreground transition-colors duration-150 motion-reduce:transition-none group-selected:font-semibold group-selected:text-accent-foreground">
                {item.label}
              </Text>
            </Tab>
          );
        })}
      </Tabs>
    );
  }

  function OverviewPage() {
    return (
      <View class="gap-4">
        <Card>
          <View class="flex-row items-start justify-between gap-4">
            <View class="flex-1 gap-1">
              <Text class="text-[11px] font-semibold tracking-widest text-muted-foreground">SERVICE STATUS</Text>
              <Text class="text-2xl font-bold text-card-foreground">
                {serviceCount() > 0 ? `${serviceCount()} 项服务正在运行` : "等待开启服务"}
              </Text>
              <Text class="text-xs leading-5 text-muted-foreground">
                {`本机 ${primaryIp()} · 局域网与虚拟网文件共享`}
              </Text>
            </View>
            <StatusPill label={statusLabel()} tone={statusTone()} />
          </View>
          <View class="flex-row flex-wrap gap-2">
            <Tag label={`${ftpsOn() ? "FTPS" : "FTP"} · ${cfg().ftpPort}`} tone={ftpOn() ? "info" : "neutral"} />
            <Tag label="mDNS" tone={mdnsOn() ? "ok" : "neutral"} />
            <Tag label="SMB" tone={smbOn() ? "ok" : "neutral"} />
            <Tag label="ZeroTier" tone={ztStatus().online ? "info" : "neutral"} />
          </View>
          <View class="flex-row flex-wrap gap-2">
            <Metric label="FTP 端口" value={String(cfg().ftpPort)} />
            <Metric label="分享目录" value={`${shareDirs().length} 个`} />
            <Metric label="局域网设备" value={`${devices().length} 台`} />
            <Metric label="ZeroTier 虚拟 IP" value={ztStatus().virtualIp || "未加入"} mono={!!ztStatus().virtualIp} />
          </View>
        </Card>

        <View class="flex-row flex-wrap gap-4">
          <View style={{ flex: 1, minWidth: 360 }}>
            <Card class="flex-1">
              <SectionTitle title="服务控制" subtitle="按需启停局域网共享与系统服务" />
              <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2">
                <ToggleRow
                  title="FTP 服务"
                  description={`监听 0.0.0.0:${cfg().ftpPort}，${ftpsOn() ? "显式 FTPS 强制加密" : "提供文件共享"}`}
                  checked={ftpOn()}
                  onChange={toggleFtp}
                  testID="ftp-toggle"
                />
                <Divider />
                <ToggleRow
                  title="mDNS 自动发现"
                  description="广播 _nasapp._tcp.local. 服务，每 10 秒主动刷新"
                  checked={mdnsOn()}
                  onChange={toggleMdns}
                  testID="mdns-toggle"
                />
                <Divider />
                <ToggleRow
                  title="SMB 文件共享"
                  description={
                    smbUserspace()
                      ? `${smbOn() && smbStatus().serviceRunning ? "用户态 SMB 运行中" : "免 Root 用户态 SMB"} · 端口 ${smbPort()} · ${smbStatus().shares.length} 个共享`
                      : !smbStatus().serviceRunning
                        ? "系统 SMB 服务未运行"
                        : !smbStatus().admin
                          ? "需以管理员身份运行以创建共享"
                          : `${smbStatus().shares.length} 个共享 · 物理网 + ZeroTier`
                  }
                  checked={smbOn()}
                  onChange={toggleSmb}
                  testID="smb-toggle"
                />
                <Divider />
                <ToggleRow
                  title="WebDAV 服务"
                  description={`监听 0.0.0.0:${webdavPort()}，浏览器/网盘直连${ftpsOn() ? "（HTTPS）" : ""}`}
                  checked={webdavOn()}
                  onChange={toggleWebdav}
                  testID="webdav-toggle"
                />
              </View>
            </Card>
          </View>

          <View style={{ flex: 1, minWidth: 300 }}>
            <Card class="flex-1">
              <SectionTitle title="访问信息" subtitle="其他设备通过以下地址访问共享内容" />
              <View class="gap-2 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                <KeyValue label={ftpsOn() ? "FTPS 地址" : "FTP 地址"} value={`ftp://${primaryIp()}:${cfg().ftpPort}`} mono />
                <KeyValue label="实例名称" value={cfg().instanceName} />
                <KeyValue label="认证方式" value={username() ? `账号 ${username()}` : password() ? "密码访问" : "匿名访问"} />
                <KeyValue label="传输加密" value={ftpsOn() ? "FTPS · 强制 TLS" : "明文 FTP"} />
                <KeyValue label="SMB 共享" value={smbOn() ? `${smbStatus().shares.length} 个共享` : "未开启"} />
                <If when={smbUserspace()}>
                  <KeyValue label="SMB 地址" value={`smb://${primaryIp()}:${smbPort()}`} mono />
                </If>
                <KeyValue label="WebDAV 地址" value={`${ftpsOn() ? "https" : "http"}://${primaryIp()}:${webdavPort()}`} mono />
              </View>
              <View class="flex-row flex-wrap gap-2">
                <ActionButton label="管理分享目录" small onPress={() => tab.set("shares")} />
                <ActionButton label="查看网络发现" small onPress={() => tab.set("network")} />
                <ActionButton label="打开设置" small tone="ghost" onPress={() => tab.set("settings")} />
              </View>
            </Card>
          </View>
        </View>
      </View>
    );
  }

  function DirectoryBrowser() {
    const isAndroidSource = () => dirSource() === "android";
    const needsGrant = () => isAndroidSource() && !androidStorage().granted;
    const entries = () => dirListing()?.entries ?? [];
    const parent = () => dirListing()?.parent ?? "";
    const volumes = () => androidStorage().volumes;
    const isCurrentVolume = (path: string) => {
      const current = dirListing()?.path ?? "";
      return current === path || current.startsWith(`${path}/`);
    };
    const goParent = () => {
      const target = parent();
      if (target && !dirBusy()) loadDirectory(target);
    };
    const title = () => {
      if (dirPickerMode() === "web") return "选择 Web 管理界面目录";
      return isAndroidSource() || androidStorage().supported ? "添加 Android 分享目录" : "选择 NAS 上的分享目录";
    };
    const subtitle = () => {
      if (needsGrant()) {
        return dirPickerMode() === "web"
          ? "先允许“所有文件访问”，才能读取设备上的 Web 界面目录"
          : "先允许“所有文件访问”，才能读取设备上的原目录";
      }
      if (!isAndroidSource() && androidStorage().supported && !androidStorage().granted) {
        return "请先在 NAS 设备上允许本应用的“所有文件访问”权限，再浏览 Android 分享目录";
      }
      if (dirPickerMode() === "web") return "选中存放 nsh web 打包产物的目录，导入后管理界面立即生效";
      if (isAndroidSource()) return "直接共享原文件夹，不复制文件";
      return androidStorage().supported
        ? "逐层浏览 NAS 上的 Android 存储目录，选中后添加为分享目录"
        : "逐层浏览 NAS 上的目录，选中后添加为分享目录";
    };
    return (
      <View class="gap-4">
        <Card>
          <SectionTitle
            title={title()}
            subtitle={subtitle()}
            right={
              <If when={androidStorage().supported}>
                <Tag
                  label={androidStorage().granted ? "已授权" : "待授权"}
                  tone={androidStorage().granted ? "ok" : "warn"}
                />
              </If>
            }
          />
          <If
            when={needsGrant()}
            else={
              <View class="gap-3">
                <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                  <Text class="text-[11px] font-medium text-muted-foreground">当前目录</Text>
                  <Text class="font-mono text-xs leading-5 text-card-foreground">
                    {dirListing()?.path ||
                      (isAndroidSource() || androidStorage().supported
                        ? "正在读取目录…"
                        : "根目录（点下方盘符或文件夹进入）")}
                  </Text>
                </View>
                <If when={androidStorage().supported}>
                  <View class="gap-1.5">
                    <Text class="text-[11px] font-medium text-muted-foreground">存储位置</Text>
                    <View class="flex-row flex-wrap gap-2">
                      {volumes().map((volume) => (
                        <ActionButton
                          label={volume.label}
                          small
                          tone={isCurrentVolume(volume.path) ? "primary" : "secondary"}
                          busy={dirBusy()}
                          disabled={dirBusy()}
                          onPress={() => loadDirectory(volume.path)}
                          testID={`android-volume-${volume.path}`}
                        />
                      ))}
                    </View>
                  </View>
                </If>
                <View class="flex-row flex-wrap gap-2">
                  <ActionButton
                    label="取消"
                    tone="ghost"
                    small
                    onPress={closeDirectoryPicker}
                    testID="android-dir-back"
                  />
                  <ActionButton
                    label="上一级"
                    small
                    busy={dirBusy()}
                    disabled={!parent() || dirBusy()}
                    onPress={goParent}
                    testID="android-dir-up"
                  />
                  <ActionButton
                    label={
                      dirBusy()
                        ? "读取中…"
                        : dirPickerMode() === "web"
                          ? "导入此目录"
                          : "选择当前目录"
                    }
                    tone="primary"
                    small
                    busy={dirBusy()}
                    disabled={dirBusy() || !dirListing()?.path}
                    onPress={confirmDirectory}
                    testID="android-dir-confirm"
                  />
                </View>
                <If when={!!dirError()}>
                  <Text class="text-xs leading-5 text-destructive">{dirError()}</Text>
                </If>
                <If
                  when={entries().length === 0 && !dirBusy()}
                  else={
                    <List
                      each={entries()}
                      keyExtractor={(entry) => entry.path}
                      estimatedItemSize={36}
                      viewport="parent"
                      class="rounded-xl border border-border"
                      contentClass="gap-1 p-2"
                      testID="android-dir-list"
                    >
                      {(entry) => (
                        <ActionButton
                          label={entry().name}
                          align="start"
                          class="w-full"
                          busy={dirBusy()}
                          disabled={dirBusy()}
                          onPress={() => loadDirectory(entry().path)}
                          testID={`android-dir-${entry().name}`}
                        />
                      )}
                    </List>
                  }
                >
                  <Empty title="这里没有子文件夹" detail="可以选择当前目录，或点“上一级”返回。" />
                </If>
              </View>
            }
          >
            <View class="gap-3">
              <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                <Text class="text-xs leading-5 text-card-foreground">
                  {dirPickerMode() === "web"
                    ? "为了读取 Web 界面目录，需要允许 NSH NAS 访问设备上的所有文件。导入时只会把所选目录复制到应用私有目录，不会上传或删除其他文件。"
                    : "为了直接共享原目录，需要允许 NSH NAS 访问设备上的所有文件。这个权限只用于浏览并共享你主动选择的目录；不会上传或删除其他文件。"}
                </Text>
                <Text class="text-[11px] leading-4 text-muted-foreground">{androidStorage().detail}</Text>
              </View>
              <View class="flex-row flex-wrap gap-2">
                <ActionButton
                  label="取消"
                  tone="ghost"
                  small
                  onPress={closeDirectoryPicker}
                  testID="android-storage-cancel"
                />
                <ActionButton
                  label="打开所有文件访问设置"
                  tone="primary"
                  small
                  onPress={requestAndroidStorage}
                  testID="android-storage-grant"
                />
              </View>
              <If when={!!dirError()}>
                <Text class="text-xs leading-5 text-destructive">{dirError()}</Text>
              </If>
            </View>
          </If>
        </Card>
      </View>
    );
  }

  function SharesPageContent() {
    return (
      <View class="flex-row flex-wrap gap-4">
        <View style={{ flex: 1, minWidth: 340 }}>
          <Card class="flex-1">
            <SectionTitle
              title="分享目录"
              subtitle="FTP 与 SMB 共用；FTP 根目录下以文件夹名呈现"
              right={<Tag label={`${shareDirs().length} 个`} />}
            />
            <If when={androidStorage().supported}>
              <View class="gap-1.5 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                <View class="flex-row items-center justify-between gap-3">
                  <Text class="text-xs font-medium text-card-foreground">Android 原目录共享</Text>
                  <Tag
                    label={androidStorage().granted ? "所有文件访问已授权" : "需要所有文件访问权限"}
                    tone={androidStorage().granted ? "ok" : "warn"}
                  />
                </View>
                <Text class="text-[11px] leading-4 text-muted-foreground">{androidStorage().detail}</Text>
                <If when={!androidStorage().granted}>
                  <View class="flex-row">
                    <ActionButton
                      label="去授权"
                      tone="primary"
                      small
                      onPress={openDirectoryPicker}
                      testID="android-storage-authorize"
                    />
                  </View>
                </If>
              </View>
            </If>
            <If
              when={shareDirs().length === 0}
              else={
                <View class="gap-2">
                  {shareDirs().map((p, index) => (
                    <View class="flex-row items-center gap-3 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                      <View class="flex-1 gap-0.5">
                        <Text class="text-sm font-medium text-card-foreground">{dirName(p)}</Text>
                        <Text style={{ numberOfLines: 1 }} class="font-mono text-[11px] text-muted-foreground">
                          {p}
                        </Text>
                      </View>
                      <View class="flex-row items-center gap-1">
                        <ActionButton
                          label={cfg().readonlyDirs.includes(p) ? "只读" : "可写"}
                          small
                          tone={cfg().readonlyDirs.includes(p) ? "secondary" : "ghost"}
                          testID={`readonly-share-${index}`}
                          accessibilityLabel={`${dirName(p)} 读写权限`}
                          onPress={() => nas.setShareReadonly(p, !cfg().readonlyDirs.includes(p))}
                        />
                        <If when={!isWeb}>
                          <ActionButton
                            label="打开"
                            small
                            testID={`open-share-${index}`}
                            onPress={() => openShareFolder(p)}
                          />
                        </If>
                        <ActionButton label="移除" small tone="ghost" onPress={() => removeShareDir(p)} />
                      </View>
                    </View>
                  ))}
                </View>
              }
            >
              <Empty title="还没有分享目录" detail="点击下方按钮添加需要共享的文件夹。" />
            </If>
            <View class="flex-row">
              <ActionButton
                label={picking() ? "选择中…" : "＋ 添加分享目录"}
                tone="primary"
                small
                busy={picking()}
                disabled={picking()}
                onPress={addShareDir}
              />
            </View>
          </Card>
        </View>

        <View style={{ flex: 1, minWidth: 300 }}>
          <Card class="flex-1">
            <SectionTitle title="服务参数" subtitle="当前实例的运行配置" />
            <Field label="实例名称">
              <TextInput value={cfg().instanceName} onChange={() => {}} editable={false} accessibilityLabel="实例名称" />
            </Field>
            <Field label="FTP 端口">
              <TextInput value={String(cfg().ftpPort)} onChange={() => {}} editable={false} accessibilityLabel="FTP 端口" />
            </Field>
            <If when={smbUserspace()}>
              <Field label="SMB 端口" hint="Android 用户态 SMB 默认 1445；1024 以下端口需要 Root">
                <TextInput
                  value={String(smbPort())}
                  onChange={(v) => smbPort.set(Number(v) || 0)}
                  accessibilityLabel="SMB 端口"
                  testID="smb-port-input"
                />
              </Field>
              <View class="flex-row flex-wrap gap-2">
                <ActionButton
                  label="保存 SMB 端口"
                  small
                  tone="primary"
                  onPress={saveSmbPort}
                  testID="save-smb-port"
                />
              </View>
              <View class="rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                <Text class="text-[11px] leading-5 text-muted-foreground">
                  Android 使用内置纯 Rust SMB2/3 服务端，免 Root 默认监听 1445。需先在“安全”页设置访问用户名和密码。Windows 资源管理器不能直接连接非 445 端口，请在支持指定端口的客户端中填写上方 SMB 地址。
                </Text>
              </View>
            </If>
            <Field label="WebDAV 端口" hint="1-65535，修改后立即生效">
              <TextInput
                value={String(webdavPort())}
                onChange={(v) => webdavPort.set(Number(v) || 0)}
                accessibilityLabel="WebDAV 端口"
                testID="webdav-port-input"
              />
            </Field>
            <View class="flex-row flex-wrap gap-2">
              <ActionButton label="保存端口" small tone="primary" onPress={saveWebdavPort} />
            </View>
            <View class="rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
              <Text class="text-[11px] leading-5 text-muted-foreground">
                FTP 根目录会显示每个分享文件夹的名称；修改端口或目录后，正在运行的 FTP 服务会自动重启。
              </Text>
            </View>
          </Card>
        </View>
      </View>
    );
  }

  function SharesPage() {
    return (
      <If when={dirPickerOpen()} else={<SharesPageContent />}>
        <DirectoryBrowser />
      </If>
    );
  }

  function NetworkPage() {
    return (
      <View class="gap-4">
        <View class="flex-row flex-wrap gap-4">
          <View style={{ flex: 1, minWidth: 340 }}>
            <Card class="flex-1">
              <SectionTitle
                title="ZeroTier 虚拟网"
                subtitle={`节点 ${ztStatus().nodeId || "启动中…"} · ${ztStatus().online ? "在线" : "等待网络"}`}
                right={
                  <StatusPill
                    label={ztStatus().online ? "节点在线" : "节点离线"}
                    tone={ztStatus().online ? "ok" : "idle"}
                  />
                }
              />
              <View class="flex-row flex-wrap gap-2">
                {ztStatus().virtualIp ? (
                  <Tag label={`虚拟 IP · ${ztStatus().virtualIp}`} tone="info" />
                ) : (
                  <Tag label="尚未分配虚拟 IP" />
                )}
              </View>
              <Field label="网络 ID" hint="16 位十六进制；留空即离开网络">
                <TextInput
                  value={ztInput()}
                  onChange={(v) => ztInput.set(v)}
                  placeholder="例如 8056c2e21c000001"
                  accessibilityLabel="ZeroTier 网络 ID"
                />
              </Field>
              <View class="flex-row flex-wrap gap-2">
                <ActionButton
                  label={ztInput().trim() ? "加入网络" : "离开网络"}
                  tone={ztInput().trim() ? "primary" : "secondary"}
                  small
                  onPress={applyZtNetwork}
                />
              </View>
              <View class="rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                <Text class="text-[11px] leading-5 text-muted-foreground">
                  加入后，FTP、SMB 与 WebDAV 会同时监听物理网与 ZeroTier 虚拟 IP（分别需对应服务开启）。
                </Text>
              </View>
            </Card>
          </View>

          <View style={{ flex: 1, minWidth: 340 }}>
            <Card class="flex-1">
              <SectionTitle
                title="局域网发现"
                subtitle={`${devices().length} 台设备 · 每 10 秒自动刷新`}
                right={<Tag label={mdnsOn() ? "发现中" : "已关闭"} tone={mdnsOn() ? "ok" : "neutral"} />}
              />
              <View class="flex-row items-center gap-2 rounded-lg bg-secondary/35 px-3 py-2">
                <View class={"h-1.5 w-1.5 rounded-full " + (mdnsOn() ? "bg-primary" : "bg-muted-foreground")} />
                <Text class="flex-1 text-[11px] leading-4 text-muted-foreground">
                  {mdnsOn()
                    ? `自动刷新：每 ${DISCOVERY_REFRESH_MS / 1000} 秒${lastDiscoveryRefresh() ? ` · 上次刷新 ${formatClock(lastDiscoveryRefresh())}` : ""}`
                    : "mDNS 自动发现已关闭，开启后可刷新局域网设备。"}
                </Text>
              </View>
              <If
                when={devices().length === 0}
                else={
                  <View class="gap-1">
                    {devices().map((d) => (
                      <View class="flex-row items-center justify-between gap-3 border-b border-border py-2">
                        <View class="flex-1 flex-row items-center gap-2">
                          <Text style={{ numberOfLines: 1 }} class="text-xs text-card-foreground">
                            {d.name}
                          </Text>
                          {d.isSelf && <Tag label="本机" tone="info" />}
                        </View>
                        <Text class="font-mono text-[11px] text-muted-foreground">{d.detail}</Text>
                      </View>
                    ))}
                  </View>
                }
              >
                <Empty
                  title={mdnsOn() ? "正在搜索局域网设备…" : "当前不会发现局域网设备"}
                  detail={mdnsOn() ? "正在浏览 _nasapp._tcp.local. 服务。" : "可在概览页重新开启 mDNS 自动发现。"}
                />
              </If>
            </Card>
          </View>
        </View>

        <Card>
          <SectionTitle title="网络接口" subtitle={`本机主要地址 ${primaryIp()}`} />
          <View class="gap-1">
            {interfaces().map((i) => (
              <View class="flex-row items-center gap-3 rounded-lg px-2 py-1.5">
                <Text class="w-[130px] font-mono text-xs text-card-foreground">{i.ip}</Text>
                <Text class="flex-1 text-xs text-muted-foreground">{i.name}</Text>
              </View>
            ))}
          </View>
        </Card>
      </View>
    );
  }

  function SecurityPage() {
    return (
      <View class="gap-4">
        <View class="flex-row flex-wrap gap-4">
          <View style={{ flex: 1, minWidth: 340 }}>
            <Card class="flex-1">
              <SectionTitle
                title="访问密码"
                subtitle="FTP 访问凭据；留空用户名即匿名访问"
                right={<Tag label={username() ? "需要认证" : "匿名访问"} tone={username() ? "ok" : "warn"} />}
              />
              <Field label="用户名" hint="留空表示匿名访问">
                <TextInput
                  value={username()}
                  onChange={(v) => username.set(v)}
                  placeholder="留空为匿名"
                  accessibilityLabel="FTP 用户名"
                />
              </Field>
              <Field label="密码">
                <TextInput
                  masked
                  value={password()}
                  onChange={(v) => password.set(v)}
                  placeholder="访问密码"
                  accessibilityLabel="FTP 密码"
                />
              </Field>
              <View class="flex-row">
                <ActionButton label="保存密码" tone="primary" small onPress={savePassword} />
              </View>
              <View class="rounded-xl border border-info/30 bg-info/10 px-3 py-2.5">
                <Text class="text-[11px] leading-5 text-info">
                  修改后若 FTP 正在运行，服务会自动重启使密码立即生效。
                </Text>
              </View>
            </Card>
          </View>

          <View style={{ flex: 1, minWidth: 300 }}>
            <If when={smbUserspace()}>
              <Card class="flex-1">
                <SectionTitle title="SMB 权限" subtitle="Android 用户态 SMB2/3" />
                <View class="gap-2.5 rounded-xl border border-border bg-secondary/35 px-3 py-3">
                  <Text class="text-xs leading-5 text-muted-foreground">
                    Android 使用内置用户态 SMB2/3 服务端，无需 Root，默认监听 1445。共享目录可直接读写；访问用户名和密码与 FTP/WebDAV 共用，需先在“安全”页设置用户名和密码后才能开启 SMB。
                  </Text>
                  <View class="flex-row flex-wrap gap-2">
                    <Tag label={smbOn() ? "SMB 已开启" : "SMB 未开启"} tone={smbOn() ? "ok" : "neutral"} />
                    <Tag label={`用户态 SMB :${smbPort()}`} tone="info" />
                  </View>
                  <KeyValue
                    label="访问认证"
                    value={username() && password() ? `账号 ${username()}` : "未设置（需用户名和密码）"}
                  />
                </View>
                <View class="rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
                  <Text class="text-[11px] leading-5 text-muted-foreground">
                    Windows 资源管理器默认连接 445 端口，不能直接访问非标准端口；请使用支持指定端口的 SMB 客户端连接 smb://{primaryIp()}:{smbPort()}。使用 1024 以下端口需要 Root；Android 不使用 Windows 临时专用账号。
                  </Text>
                </View>
              </Card>
            </If>
            <If when={!smbUserspace()}>
            <Card class="flex-1">
              <SectionTitle title="SMB 权限" subtitle="Windows 账号与临时专用账号" />
              <View class="gap-2.5 rounded-xl border border-border bg-secondary/35 px-3 py-3">
                <Text class="text-xs leading-5 text-muted-foreground">
                  默认使用 Windows 账号与 NTFS 权限；也可为本次会话创建临时专用账号，只授予分享目录的修改权限，不加入管理员组。
                </Text>
                <View class="flex-row flex-wrap gap-2">
                  <Tag label={smbOn() ? "SMB 已开启" : "SMB 未开启"} tone={smbOn() ? "ok" : "neutral"} />
                  <Tag label={smbStatus().admin ? "管理员" : "普通权限"} tone={smbStatus().admin ? "info" : "warn"} />
                  <If when={smbTempOn() && smbStatus().tempAccountActive}>
                    <Tag label="临时账号生效中" tone="info" />
                  </If>
                </View>
              </View>
              <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2">
                <ToggleRow
                  title="临时专用账号"
                  description={
                    !smbOn()
                      ? "先开启 SMB 文件共享后再启用。"
                      : !smbStatus().admin
                        ? "需要以管理员身份运行；当前账号无法创建或清理专用账号。"
                        : smbTempOn() && !smbStatus().tempAccountActive
                          ? "临时账号未激活；请查看运行日志或以管理员身份重新开启 SMB。"
                          : smbTempOn()
                            ? "仅能访问已授权分享目录；关闭 SMB、退出或下次启动时自动删除。"
                            : "为本次会话创建随机密码的专用账号，仅授予分享目录修改权限。"
                  }
                  checked={smbTempOn()}
                  disabled={!smbOn() || !smbStatus().admin}
                  onChange={toggleSmbTempAccount}
                  testID="smb-temp-account-toggle"
                />
              </View>
              <If when={smbTempOn() && smbStatus().tempAccountActive}>
                <View class="gap-2 rounded-xl border border-info/30 bg-info/10 px-3 py-2.5">
                  <Text class="text-xs font-medium text-info">本次会话的 SMB 临时凭据</Text>
                  <View class="gap-1.5">
                    <KeyValue label="用户名" value={smbStatus().tempAccountUsername} mono />
                    <KeyValue label="密码" value={smbStatus().tempAccountPassword} mono />
                    <KeyValue
                      label="连接地址"
                      value={
                        smbStatus().shares.length > 0
                          ? `\\\\${primaryIp()}\\${smbStatus().shares[0]}`
                          : "等待 SMB 共享"
                      }
                      mono={smbStatus().shares.length > 0}
                    />
                  </View>
                  <View class="flex-row flex-wrap gap-2">
                    <ActionButton
                      label="复制用户名"
                      small
                      testID="copy-smb-username"
                      onPress={() => void copySmbCredential(smbStatus().tempAccountUsername, "用户名")}
                    />
                    <ActionButton
                      label="复制密码"
                      small
                      testID="copy-smb-password"
                      onPress={() => void copySmbCredential(smbStatus().tempAccountPassword, "密码")}
                    />
                  </View>
                </View>
              </If>
              <Text class="text-[11px] leading-5 text-muted-foreground">
                关闭 SMB、退出应用或下次启动时会自动删除账号并撤销专用目录权限；异常强退的残留会在下次管理员启动时回收。应用不会把临时密码写入磁盘。
              </Text>
            </Card>
            </If>
          </View>
        </View>

        <Card>
          <SectionTitle
            title="FTPS 传输加密"
            subtitle="在 FTP 端口上强制使用 TLS，保护账号、命令和文件内容"
            right={<Tag label={ftpsOn() ? "强制 TLS" : "未启用"} tone={ftpsOn() ? "ok" : "neutral"} />}
          />
          <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2">
            <ToggleRow
              title="启用 FTPS"
              description={
                ftpsOn()
                  ? "显式 FTPS（AUTH TLS）；数据通道必须使用 PROT P 加密。"
                  : "当前 FTP 为明文连接；开启后客户端必须改用显式 FTPS。"
              }
              checked={ftpsOn()}
              onChange={toggleFtps}
              testID="ftps-toggle"
            />
          </View>
          <If when={ftpsOn()}>
            <View class="gap-2 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
              <Text class="text-xs leading-5 text-muted-foreground">
                首次连接时，在 FTP 客户端核对该证书的 SHA-256 指纹：
              </Text>
              <Text
                testID="ftps-fingerprint"
                class="font-mono text-xs leading-5 text-card-foreground"
              >
                {formatFingerprint(ftpsInfo().fingerprint)}
              </Text>
              <Text class="text-[11px] leading-5 text-muted-foreground">
                自签证书（可导入客户端或系统证书存储）：
              </Text>
              <Text
                testID="ftps-cert-path"
                class="font-mono text-[11px] leading-5 text-muted-foreground"
              >
                {ftpsInfo().certPath}
              </Text>
            </View>
          </If>
          <View class="rounded-xl border border-info/30 bg-info/10 px-3 py-2.5">
            <Text class="text-[11px] leading-5 text-info">
              客户端选择“显式 FTP over TLS（AUTH TLS）”并启用“要求 SSL/TLS 加密数据通道（PROT P）”。启用后明文登录会被拒绝，ZeroTier 虚拟网 FTP 同样生效。本机地址变化会重新签发证书，请以当前指纹为准。
            </Text>
          </View>
        </Card>

        <If when={!isWeb}>
          <Card>
            <SectionTitle
              title="远程管理"
              subtitle="在另一台设备的浏览器用同一套界面管理本机配置"
              right={<Tag label={adminOn() ? "已开启" : "未开启"} tone={adminOn() ? "ok" : "neutral"} />}
            />
            <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2">
              <ToggleRow
                title="启用远程管理"
                description={
                  username() || password()
                    ? "开启后可在局域网或 ZeroTier 虚拟网内通过浏览器远程管理；登录凭据复用上方的访问用户名和密码。"
                    : "需先在上方设置用户名和密码；远程管理禁止匿名访问。"
                }
                checked={adminOn()}
                disabled={!username() && !password()}
                onChange={toggleAdmin}
                testID="admin-toggle"
              />
            </View>
            <View class="gap-2 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
              <Text class="text-xs leading-5 text-muted-foreground">
                远程设备用浏览器管理时，需要一份 Web 管理界面。点击下方按钮选择由 <Text class="font-mono">nsh package --target web</Text> 生成的产物目录，应用会自行导入到本机私有目录（无需 root / adb），导入后立即生效，重复导入即更新界面。
              </Text>
              <View class="flex-row flex-wrap gap-2">
                <ActionButton
                  label={picking() ? "读取中…" : "导入 Web 界面"}
                  small
                  tone="primary"
                  busy={picking()}
                  disabled={picking()}
                  onPress={() => void importWebInterface()}
                  testID="import-web-dir"
                />
              </View>
            </View>
            <If when={adminOn()}>
              <View class="gap-3">
                <Field label="管理端口" hint="1-65535，默认 8088，修改后立即生效">
                  <TextInput
                    value={String(adminPort())}
                    onChange={(v) => adminPort.set(Number(v) || 0)}
                    accessibilityLabel="远程管理端口"
                    testID="admin-port-input"
                  />
                </Field>
                <View class="flex-row flex-wrap gap-2">
                  <ActionButton label="保存端口" small tone="primary" onPress={saveAdminPort} />
                </View>
                <View class="gap-1.5 rounded-xl border border-info/30 bg-info/10 px-3 py-2.5">
                  <Text class="text-xs font-medium text-info">远程管理地址</Text>
                  <KeyValue label="地址" value={adminUrl()} mono />
                  <Text class="text-[11px] leading-5 text-info">
                    在浏览器打开该地址，输入上方设置的用户名和密码即可登录。管理接口为明文 HTTP + Basic Auth，请仅在可信局域网或 ZeroTier 虚拟网内使用。
                  </Text>
                </View>
              </View>
            </If>
          </Card>
        </If>
      </View>
    );
  }

  function LogsPage() {
    return (
      <Card class="flex-1" style={{ flex: 1, minHeight: 0 }}>
        <SectionTitle
          title="运行日志"
          subtitle="保留最近 100 条；拖动可选择日志文本。"
          right={
            <View class="flex-row items-center gap-2">
              <Tag label={`${logs().length} 条`} tone="info" />
              <ActionButton
                label="全选"
                small
                tone="ghost"
                disabled={logs().length === 0}
                testID="select-all-logs"
                onPress={() => logSelectRef?.selectAll()}
              />
              <ActionButton
                label={logsCopied() ? "已复制" : "复制日志"}
                small
                disabled={logs().length === 0}
                testID="copy-logs"
                onPress={() => void copyLogs()}
              />
            </View>
          }
        />
        <Scroll
          ref={(node) => {
            logScrollRef = node;
          }}
          testID="log-console"
          class="flex-1 rounded-xl border border-border bg-console"
          style={{ flex: 1, minHeight: 160 }}
        >
          <View
            ref={(node) => {
              logSelectRef = node;
            }}
            selectable
            onSelectionChange={({ text }) => selectedLogText.set(text)}
            testID="log-selectable"
            class="gap-0.5 p-3 selection:bg-primary"
          >
            <If
              when={logs().length > 0}
              else={
                <Text class="font-mono text-xs leading-5 text-console-muted">
                  暂无运行日志。开启服务后，状态与错误会显示在这里。
                </Text>
              }
            >
              <View class="gap-0.5">
                {logs().map((line, index) => (
                  <View class="flex-row items-start gap-2 py-0.5">
                    <Text class="w-[24px] font-mono text-[11px] leading-5 text-console-muted">
                      {String(index + 1).padStart(2, "0")}
                    </Text>
                    <Text class="flex-1 font-mono text-xs leading-5 text-console-foreground">{line}</Text>
                  </View>
                ))}
              </View>
            </If>
          </View>
        </Scroll>
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <View class="h-1.5 w-1.5 rounded-full bg-primary" />
            <Text class="text-[11px] text-muted-foreground">
              拖动可选择日志文本，右键或 Ctrl/⌘+C 复制
            </Text>
          </View>
          <Text class="text-[11px] text-muted-foreground" testID="log-selection-count">
            {selectedLogText() ? `已选中 ${selectedLogText().length} 个字符` : "可选取文本"}
          </Text>
        </View>
      </Card>
    );
  }

  function Content() {
    return (
      <View class="flex-1" style={{ flex: 1, minHeight: 0 }}>
        <If
          when={dirPickerOpen() && dirPickerMode() === "web"}
          else={
            <If
              when={tab() === "logs"}
              else={
                <Scroll class="flex-1" style={{ flex: 1 }} testID="main-scroll">
                  <View class="gap-4 p-4 md:p-6" style={{ width: "100%" }}>
                    <If when={tab() === "overview"}>
                      <OverviewPage />
                    </If>
                    <If when={tab() === "shares"}>
                      <SharesPage />
                    </If>
                    <If when={tab() === "network"}>
                      <NetworkPage />
                    </If>
                    <If when={tab() === "security"}>
                      <SecurityPage />
                    </If>
                    <If when={tab() === "settings"}>
                      <SettingsPage />
                    </If>
                  </View>
                </Scroll>
              }
            >
              <View class="flex-1 gap-4 p-4 md:p-6" style={{ flex: 1, minHeight: 0 }}>
                <LogsPage />
              </View>
            </If>
          }
        >
          <Scroll class="flex-1" style={{ flex: 1 }} testID="web-dir-scroll">
            <View class="gap-4 p-4 md:p-6" style={{ width: "100%" }}>
              <DirectoryBrowser />
            </View>
          </Scroll>
        </If>
      </View>
    );
  }

  function SettingsPage() {
    return (
      <View class="gap-4">
        <Card>
          <SectionTitle title="外观" subtitle="跟随系统或固定外观；设置会保存在本机。" />
          <ThemeSwitcher />
        </Card>

        <If when={!isAndroid && !isWeb}>
          <Card>
            <SectionTitle title="启动与后台" subtitle="控制主窗口关闭后的行为与 Windows 登录启动" />
            <View class="gap-1 rounded-xl border border-border bg-secondary/35 px-3 py-2">
              <ToggleRow
                title="后台任务模式"
                description={
                  backgroundMode()
                    ? "关闭窗口时隐藏到系统托盘，FTP、mDNS、ZeroTier 与 SMB 服务继续运行。右键托盘图标可退出应用。"
                    : "关闭窗口时退出应用并停止共享服务。"
                }
                checked={backgroundMode()}
                onChange={toggleBackgroundMode}
                testID="background-mode-toggle"
              />
              <Divider />
              <ToggleRow
                title="开机自启"
                description={
                  !autoStartReady()
                    ? "正在读取 Windows 启动项…"
                    : autoStart()
                      ? "登录 Windows 后自动启动 NSH NAS。"
                      : "登录 Windows 后不会自动启动。"
                }
                checked={autoStart()}
                disabled={!autoStartReady() || autoStartBusy()}
                onChange={toggleAutoStart}
                testID="autostart-toggle"
              />
            </View>
            <If when={!!autoStartError()}>
              <Text class="text-xs leading-5 text-destructive">{autoStartError()}</Text>
            </If>
            <View class="rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
              <Text class="text-[11px] leading-5 text-muted-foreground">
                开机自启由 Windows 启动项管理；若在系统设置中关闭，应用会把这里同步为未开启。
              </Text>
            </View>
          </Card>
        </If>
        <If when={isAndroid}>
          <Card>
            <SectionTitle title="启动与后台" subtitle="Android 的进程与启动由系统管理" />
            <View class="gap-1.5 rounded-xl border border-border bg-secondary/35 px-3 py-2.5">
              <Text class="text-xs leading-5 text-card-foreground">
                Android 版暂不支持开机自启动和托盘后台模式。NSH 的登录启动接口只适用于桌面系统，因此这里不再显示 Windows 的启动项开关。
              </Text>
              <Text class="text-[11px] leading-5 text-muted-foreground">
                离开应用或系统回收进程后，共享服务可能停止；可在系统设置中将 NSH NAS 设为不限制电量使用，以减少后台被停止。
              </Text>
            </View>
          </Card>
        </If>
      </View>
    );
  }

  return (
    <Window
      id="main"
      title="NSH NAS"
      defaultSize={{ width: 1180, height: 800 }}
      minSize={{ width: 760, height: 560 }}
      closeOnPress={false}
      onClosePress={handleClosePress}
      ref={(node) => {
        mainWindow = node;
      }}
    >
      <View
        class="flex-1 bg-background"
        style={{
          paddingTop: "env(safe-area-inset-top)",
          paddingBottom: "env(safe-area-inset-bottom)",
          paddingLeft: "env(safe-area-inset-left)",
          paddingRight: "env(safe-area-inset-right)",
        }}
      >
        <View class="flex-1 flex-row">
          <If when={!compact()}>
            <Sidebar />
          </If>
          <View class="flex-1" style={{ minWidth: 0 }}>
            <Header />
            <If when={compact()}>
              <MobileNav />
            </If>
            <Content />
          </View>
        </View>
      </View>
    </Window>
  );
}

// Web 远程管理：先展示登录门，校验通过并切换数据层后再挂载与本机一致的界面。
// 本机 / Android 直接挂载主界面，行为完全不变。
function Root() {
  // 本机 / Android：直接挂载主界面，行为完全不变。
  if (platform.os !== "web") return <App />;
  return <WebRoot />;
}

function WebRoot() {
  const ready = signal(false);
  const connection = signal<RemoteConnection>({ connected: false, error: "" });
  return (
    <If
      when={ready()}
      else={<RemoteLogin onConnection={(c) => connection.set(c)} onConnected={() => ready.set(true)} />}
    >
      <View class="flex-1">
        <If when={!connection().connected && connection().error !== ""}>
          <View class="bg-destructive px-4 py-2">
            <Text class="text-xs text-primary-foreground">
              {"远程连接已断开：" + connection().error}
            </Text>
          </View>
        </If>
        <View class="flex-1">
          <App />
        </View>
      </View>
    </If>
  );
}

mount(Root);
