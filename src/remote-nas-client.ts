//! 远程管理数据层：以同步外观适配现有 `NasClient` 接口。
//!
//! 后台定时 `GET /api/state` 刷新本地状态缓存并收集事件；读方法直接返回缓存，
//! 写方法通过 `POST /api/call` 异步下发（结果由服务端事件流回显，失败写入错误日志）。
//! 认证复用 A 机现有账号密码的 Basic Auth；所有请求同源，由 A 机管理服务 serve 页面。

import type {
  AndroidDirectoryJs,
  AndroidStorageStatusJs,
  ConfigJs,
  EventJs,
  FtpsInfoJs,
  IfaceJs,
  NasClient,
  RemoteState,
  SmbStatusJs,
  ZtStatusJs,
} from "./nas-types";

const POLL_MS = 300;

function emptyState(): RemoteState {
  return {
    config: {
      instanceName: "",
      ftpPort: 2121,
      shareDir: "",
      shareDirs: [],
      readonlyDirs: [],
      ftpEnabled: false,
      mdnsEnabled: false,
      username: "",
      password: "",
      ztNetworkId: "",
      smbEnabled: false,
      backgroundMode: false,
      ftpsEnabled: false,
      smbTempAccount: false,
      smbPort: 445,
      webdavEnabled: false,
      webdavPort: 8080,
      adminEnabled: false,
      adminPort: 8088,
    },
    primaryIp: "",
    interfaces: [],
    ztStatus: { online: false, nodeId: "", networkId: "", virtualIp: "" },
    smbStatus: {
      admin: false,
      serviceRunning: false,
      shares: [],
      userspace: false,
      tempAccountEnabled: false,
      tempAccountActive: false,
      tempAccountUsername: "",
      tempAccountPassword: "",
    },
    ftpsInfo: { enabled: false, fingerprint: "", certPath: "" },
    androidStorageStatus: {
      supported: false,
      granted: false,
      root: "",
      detail: "",
      volumes: [],
    },
    events: [],
  };
}

export interface RemoteAuth {
  username: string;
  password: string;
}

/** 连接状态与错误供界面展示。 */
export interface RemoteConnection {
  connected: boolean;
  error: string;
}

function basicHeader(auth: RemoteAuth): string {
  return `Basic ${btoa(`${auth.username}:${auth.password}`)}`;
}

/** 校验 A 机管理服务的可达性与凭据，不涉及后台轮询。 */
export async function probeAuth(auth: RemoteAuth): Promise<{ ok: boolean; error: string }> {
  try {
    const resp = await fetch("/api/health", { headers: { Authorization: basicHeader(auth) } });
    if (resp.status === 401) {
      return { ok: false, error: "用户名或密码错误" };
    }
    if (!resp.ok) {
      return { ok: false, error: `服务返回 ${resp.status}` };
    }
    const data = await resp.json();
    if (data && data.ok) {
      return { ok: true, error: "" };
    }
    return { ok: false, error: "管理服务未就绪" };
  } catch (e) {
    return { ok: false, error: `无法连接 NAS: ${String(e)}` };
  }
}

export class RemoteNasClient implements NasClient {
  private state: RemoteState = emptyState();
  private events: EventJs[] = [];
  private auth: RemoteAuth;
  private connection: RemoteConnection = { connected: false, error: "" };
  private timer: number | undefined = undefined;
  private polling = false;
  private initialPoll: Promise<void> = Promise.resolve();
  private onConnection?: (c: RemoteConnection) => void;

  constructor(auth: RemoteAuth, onConnection?: (c: RemoteConnection) => void) {
    this.auth = auth;
    this.onConnection = onConnection;
    this.start();
  }

  /** 等待首次 /api/state 拉取完成，供登录门在挂载界面前确保状态已就绪。 */
  async waitReady(): Promise<void> {
    await this.initialPoll;
  }

  /** 更新认证凭据（如首次登录）。 */
  setAuth(auth: RemoteAuth) {
    this.auth = auth;
    void this.poll();
  }

  /** 当前连接状态。 */
  getConnection(): RemoteConnection {
    return this.connection;
  }

  /** 主动探测 A 机是否可达（用于登录校验）。 */
  async probe(): Promise<{ ok: boolean; error: string }> {
    return probeAuth(this.auth);
  }

  /** 停止后台轮询（应用退出时调用）。 */
  stop() {
    if (this.timer !== undefined) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
  }

  private start() {
    this.initialPoll = this.poll();
    this.timer = setInterval(() => {
      void this.poll();
    }, POLL_MS);
  }

  private headers(): Record<string, string> {
    const token = btoa(`${this.auth.username}:${this.auth.password}`);
    return { Authorization: `Basic ${token}` };
  }

  private setConnection(next: RemoteConnection) {
    if (this.connection.connected !== next.connected || this.connection.error !== next.error) {
      this.connection = next;
      this.onConnection?.(next);
    }
  }

  /** 拉取一次只读快照，并把服务端累积的事件并入本地队列。 */
  async poll(): Promise<void> {
    if (this.polling) return;
    this.polling = true;
    try {
      const resp = await fetch("/api/state", { headers: this.headers() });
      if (resp.status === 401) {
        this.setConnection({ connected: false, error: "认证失败，请检查用户名与密码" });
        return;
      }
      if (!resp.ok) {
        this.setConnection({ connected: false, error: `管理服务返回 ${resp.status}` });
        return;
      }
      const data = (await resp.json()) as RemoteState;
      this.state = data;
      if (Array.isArray(data.events) && data.events.length > 0) {
        this.events.push(...data.events);
      }
      this.setConnection({ connected: true, error: "" });
    } catch (e) {
      this.setConnection({ connected: false, error: `无法连接 NAS: ${String(e)}` });
    } finally {
      this.polling = false;
    }
  }

  /** 下发写操作；失败时把错误作为日志事件回显到界面。 */
  private call(method: string, args: unknown[] = []): void {
    void this.callResult(method, args).catch(() => {});
  }

  /** 下发调用并等待返回值；用于目录浏览等需要异步结果的读操作。 */
  private async callResult(method: string, args: unknown[] = []): Promise<unknown> {
    let handled = false;
    try {
      const resp = await fetch("/api/call", {
        method: "POST",
        headers: { ...this.headers(), "Content-Type": "application/json" },
        body: JSON.stringify({ method, args }),
      });
      if (resp.status === 401) {
        handled = true;
        this.pushError(`${method} 失败：认证失败`);
        this.setConnection({ connected: false, error: "认证失败，请检查用户名与密码" });
        throw new Error("认证失败");
      }
      const data = await resp.json();
      if (data && data.ok === false) {
        handled = true;
        const msg = String(data.error ?? "未知错误");
        this.pushError(`${method} 失败：${msg}`);
        throw new Error(msg);
      }
      return data?.result ?? null;
    } catch (e) {
      if (!handled) {
        this.pushError(`${method} 请求失败：${String(e)}`);
        this.setConnection({ connected: false, error: `无法连接 NAS: ${String(e)}` });
      }
      throw e;
    }
  }

  private pushError(text: string) {
    this.events.push({ kind: "error", text, detail: "", on: false, isSelf: false });
  }

  private localOnly(name: string): never {
    throw new Error(`${name} 仅限本机使用，远程管理不支持`);
  }

  // ---- 同步读方法：直接返回缓存 ----
  config(): ConfigJs {
    return this.state.config;
  }
  pollEvents(): EventJs[] {
    const out = this.events;
    this.events = [];
    return out;
  }
  ftpsInfo(): FtpsInfoJs {
    return this.state.ftpsInfo;
  }
  primaryIp(): string {
    return this.state.primaryIp;
  }
  interfaces(): IfaceJs[] {
    return this.state.interfaces;
  }
  androidStorageStatus(): AndroidStorageStatusJs {
    return this.state.androidStorageStatus;
  }
  ztStatus(): ZtStatusJs {
    return this.state.ztStatus;
  }
  smbStatus(): SmbStatusJs {
    return this.state.smbStatus;
  }
  adminUrl(): string {
    return "";
  }

  // ---- 写方法：异步下发 ----
  restore(): void {
    // 远程客户端无需恢复本机服务。
  }
  setFtp(enabled: boolean): void {
    this.call("setFtp", [enabled]);
  }
  setMdns(enabled: boolean): void {
    this.call("setMdns", [enabled]);
  }
  setFtps(enabled: boolean): void {
    this.call("setFtps", [enabled]);
  }
  setBackgroundMode(enabled: boolean): void {
    this.call("setBackgroundMode", [enabled]);
  }
  addShareDir(path: string): void {
    this.call("addShareDir", [path]);
  }
  removeShareDir(path: string): void {
    this.call("removeShareDir", [path]);
  }
  setShareReadonly(path: string, readOnly: boolean): void {
    this.call("setShareReadonly", [path, readOnly]);
  }
  setPassword(username: string, password: string): void {
    this.call("setPassword", [username, password]);
    this.auth = { username, password };
  }
  setZtNetwork(networkId: string): void {
    this.call("setZtNetwork", [networkId]);
  }
  setSmb(enabled: boolean): void {
    this.call("setSmb", [enabled]);
  }
  setSmbPort(port: number): void {
    this.call("setSmbPort", [port]);
  }
  setSmbTempAccount(enabled: boolean): void {
    this.call("setSmbTempAccount", [enabled]);
  }
  setWebdav(enabled: boolean): void {
    this.call("setWebdav", [enabled]);
  }
  setWebdavPort(port: number): void {
    this.call("setWebdavPort", [port]);
  }
  setAdmin(enabled: boolean): void {
    this.call("setAdmin", [enabled]);
  }
  setAdminPort(port: number): void {
    this.call("setAdminPort", [port]);
  }
  refreshDiscovery(): void {
    this.call("refreshDiscovery");
  }
  cleanupSmbAccountOnQuit(): void {
    // 远程模式下不应影响 A 机凭据。
  }
  listAndroidDirectories(path: string): AndroidDirectoryJs {
    this.call("listAndroidDirectories", [path]);
    return { path, parent: "", entries: [] };
  }
  listDir(path: string): AndroidDirectoryJs {
    this.call(this.state.androidStorageStatus.supported ? "listAndroidDirectories" : "listDir", [path]);
    return { path, parent: "", entries: [] };
  }
  async listDirAsync(path: string): Promise<AndroidDirectoryJs> {
    // Android 目标没有可读的 Unix 根目录；必须走受共享存储卷约束的目录 API。
    const method = this.state.androidStorageStatus.supported ? "listAndroidDirectories" : "listDir";
    const result = (await this.callResult(method, [path])) as AndroidDirectoryJs | null;
    return result ?? { path, parent: "", entries: [] };
  }

  // ---- 仅本机可用的能力 ----
  importWebDir(_path: string): number {
    this.localOnly("importWebDir");
    return 0;
  }
  pickFolder(): Promise<string[]> {
    return Promise.reject(new Error("pickFolder 仅限本机使用"));
  }
  openFolder(path: string): void {
    this.localOnly("openFolder");
  }
  openAndroidStorageSettings(): void {
    this.localOnly("openAndroidStorageSettings");
  }
  elevateAndEnableSmb(): void {
    this.localOnly("elevateAndEnableSmb");
  }
}
