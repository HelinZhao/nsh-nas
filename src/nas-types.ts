//! NAS 数据层的纯类型契约：不含任何 native 运行时依赖，本地与远程实现共用。

export interface AndroidDirEntryJs {
  name: string;
  path: string;
}
export interface AndroidDirectoryJs {
  path: string;
  parent: string;
  entries: AndroidDirEntryJs[];
}
export interface AndroidStorageVolumeJs {
  path: string;
  label: string;
  removable: boolean;
}
export interface AndroidStorageStatusJs {
  supported: boolean;
  granted: boolean;
  root: string;
  detail: string;
  volumes: AndroidStorageVolumeJs[];
}
export interface ConfigJs {
  instanceName: string;
  ftpPort: number;
  shareDir: string;
  shareDirs: string[];
  readonlyDirs: string[];
  ftpEnabled: boolean;
  mdnsEnabled: boolean;
  username: string;
  password: string;
  ztNetworkId: string;
  smbEnabled: boolean;
  backgroundMode: boolean;
  ftpsEnabled: boolean;
  smbTempAccount: boolean;
  smbPort: number;
  webdavEnabled: boolean;
  webdavPort: number;
  adminEnabled: boolean;
  adminPort: number;
}
export interface EventJs {
  kind: string;
  text: string;
  detail: string;
  on: boolean;
  isSelf: boolean;
}
export interface FtpsInfoJs {
  enabled: boolean;
  fingerprint: string;
  certPath: string;
}
export interface IfaceJs {
  name: string;
  ip: string;
}
export interface SmbStatusJs {
  admin: boolean;
  serviceRunning: boolean;
  shares: string[];
  userspace: boolean;
  tempAccountEnabled: boolean;
  tempAccountActive: boolean;
  tempAccountUsername: string;
  tempAccountPassword: string;
}
export interface ZtStatusJs {
  online: boolean;
  nodeId: string;
  networkId: string;
  virtualIp: string;
}

/** `/api/state` 返回的只读状态快照。 */
export interface RemoteState {
  config: ConfigJs;
  primaryIp: string;
  interfaces: IfaceJs[];
  ztStatus: ZtStatusJs;
  smbStatus: SmbStatusJs;
  ftpsInfo: FtpsInfoJs;
  androidStorageStatus: AndroidStorageStatusJs;
  events: EventJs[];
}

/** NAS 原生服务的数据访问接口；本地与远程实现均满足此契约。 */
export interface NasClient {
  restore(): void;
  config(): ConfigJs;
  setFtp(enabled: boolean): void;
  setMdns(enabled: boolean): void;
  pollEvents(): EventJs[];
  refreshDiscovery(): void;
  ftpsInfo(): FtpsInfoJs;
  setFtps(enabled: boolean): void;
  primaryIp(): string;
  interfaces(): IfaceJs[];
  setBackgroundMode(enabled: boolean): void;
  androidStorageStatus(): AndroidStorageStatusJs;
  openAndroidStorageSettings(): void;
  listAndroidDirectories(path: string): AndroidDirectoryJs;
  /** 列出指定目录的子目录（桌面/远程通用，空串表示根/盘符列表）。 */
  listDir(path: string): AndroidDirectoryJs;
  /** 异步列出子目录：本地同步包装、远程等待 HTTP 返回，供目录浏览器统一使用。 */
  listDirAsync(path: string): Promise<AndroidDirectoryJs>;
  addShareDir(path: string): void;
  removeShareDir(path: string): void;
  /** 设置某个分享目录的只读权限（对其所有子目录生效）。 */
  setShareReadonly(path: string, readOnly: boolean): void;
  setPassword(username: string, password: string): void;
  setZtNetwork(networkId: string): void;
  ztStatus(): ZtStatusJs;
  setSmb(enabled: boolean): void;
  setSmbPort(port: number): void;
  setSmbTempAccount(enabled: boolean): void;
  cleanupSmbAccountOnQuit(): void;
  elevateAndEnableSmb(): void;
  smbStatus(): SmbStatusJs;
  setWebdav(enabled: boolean): void;
  setWebdavPort(port: number): void;
  setAdmin(enabled: boolean): void;
  setAdminPort(port: number): void;
  adminUrl(): string;
  /** 导入 nsh web 产物目录到本机管理服务静态目录，返回导入文件数；仅本地实现可用。 */
  importWebDir(path: string): number;
  /** 以下方法依赖本机系统能力（文件对话框 / 资源管理器 / UAC），仅本地实现可用。 */
  pickFolder(): Promise<string[]>;
  openFolder(path: string): void;
}
