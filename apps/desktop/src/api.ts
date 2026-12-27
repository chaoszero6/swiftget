import { invoke } from "@tauri-apps/api/core";

export type Status = "queued" | "running" | "paused" | "done" | "failed";
export type After = "nothing" | "quit" | "shutdown";
export interface Item {
  id: number;
  url: string;
  name: string;
  path: string | null;
  size: number | null;
  approximate: boolean;
  video: boolean;
  done: number;
  status: Status;
  error: string | null;
  parts: [number, number, number][];
  receiving: number;
  queue: number | null;
  speed_limit: number | null;
  after: After;
  checked: "clean" | "threat" | "unknown" | null;
}
export type Extra = Pick<Item, "queue" | "speed_limit" | "after">;
export interface Details {
  connections: { state: "connecting" | "receiving" | "retrying" | "held" | "finished"; received: number }[];
  resumable: boolean | null;
  video: boolean;
}

export interface Choice {
  format: string;
  label: string;
  size: number | null;
}
export interface Video {
  title: string;
  choices: Choice[];
}
export interface Exclusions {
  download_sites: string[];
  video_sites: string[];
  file_types: string[];
}

export interface Phone {
  id: string;
  name: string;
}

export interface Prefs {
  at_once: number;
  connections: number;
  speed_limit: number;
  limited: boolean;
  quota: { megabytes: number; hours: number } | null;
  proxy: {
    mode: "system" | "direct" | "http" | "socks";
    host: string;
    port: number;
    user: string;
    password: string;
    auth: "basic" | "ntlm" | "account";
    bypass: string[];
  };
  show_window: boolean;
}

export interface Queue {
  id: number;
  name: string;
  at_once: number;
  when: "manual" | "once" | "days";
  date: string | null;
  days: number[];
  start: string;
  stop: string | null;
  every_hours: number | null;
  sync: boolean;
  after: After;
  run: { until: string | null } | null;
}

export interface Project {
  id: number;
  name: string;
  url: string;
  folder: string;
  depth: number;
  other_sites: boolean;
  max_pages: number;
  types: string[];
  skip: string[];
  offline: boolean;
  user: string;
  password: string;
  queue: number | null;
}
export interface Found {
  url: string;
  name: string;
  size: number | null;
  page: string;
}
export interface GrabProgress {
  running: boolean;
  pages: number;
  waiting: number;
  saved: number;
  failed: number;
  found: number;
  note: string | null;
  index: string | null;
}

export interface Pulse {
  quota_wait: number | null;
  ending: [After, number] | null;
  copied: string | null;
  update: { version: string } | null;
  scanning: boolean;
}

export interface Login {
  site: string;
  user: string;
  password: string;
  current: boolean;
}

export interface DeskOptions {
  clipboard: boolean;
  scan: "off" | "auto" | "custom";
  scan_program: string;
  scan_arguments: string;
  updates: string;
}

interface NewDownload {
  url: string;
  folder: string;
  format?: string;
  title?: string;
  queue: number | null;
  later: boolean;
}

export const api = {
  list: () => invoke<Item[]>("list"),
  item: (id: number) => invoke<Item>("item", { id }),
  details: (id: number) => invoke<Details>("details", { id }),
  setExtra: (id: number, value: Extra) =>
    invoke<void>("set_extra", { id, value: { queue: value.queue, speed_limit: value.speed_limit, after: value.after } }),
  showDownload: (id: number) => invoke<void>("show_download", { id }),
  defaultFolder: () => invoke<string>("default_folder"),
  add: (d: NewDownload) => invoke<number>("add", { ...d }),
  findVideo: (url: string) => invoke<Video>("find_video", { url }),
  exclusions: () => invoke<Exclusions>("exclusions"),
  setExclusions: (value: Exclusions) => invoke<void>("set_exclusions", { value }),
  prefs: () => invoke<Prefs>("prefs"),
  setPrefs: (value: Prefs, keepPassword: boolean) => invoke<void>("set_prefs", { value, keepPassword }),
  queues: () => invoke<Queue[]>("queues"),
  saveQueue: (value: Queue) => invoke<number>("save_queue", { value }),
  deleteQueue: (id: number) => invoke<void>("delete_queue", { id }),
  startQueue: (id: number) => invoke<void>("start_queue", { id }),
  stopQueue: (id: number) => invoke<void>("stop_queue", { id }),
  logins: () => invoke<Login[]>("logins"),
  setLogins: (value: Login[]) => invoke<void>("set_logins", { value }),
  deskOptions: () => invoke<DeskOptions>("desk_options"),
  setDeskOptions: (value: DeskOptions) => invoke<void>("set_desk_options", { value }),
  about: () => invoke<{ version: string; keychain: boolean }>("about"),
  openUpdate: () => invoke<void>("open_update"),
  pulse: () => invoke<Pulse>("pulse"),
  cancelEnding: () => invoke<void>("cancel_ending"),
  projects: () => invoke<Project[]>("projects"),
  saveProject: (value: Project, keepPassword: boolean) => invoke<number>("save_project", { value, keepPassword }),
  deleteProject: (id: number) => invoke<void>("delete_project", { id }),
  runProject: (id: number) => invoke<void>("run_project", { id }),
  stopProject: (id: number) => invoke<void>("stop_project", { id }),
  grabProgress: (id: number) => invoke<GrabProgress | null>("grab_progress", { id }),
  grabFound: (id: number, from: number) => invoke<Found[]>("grab_found", { id, from }),
  grabAdd: (id: number, chosen: number[], queue: number | null, later: boolean) =>
    invoke<number>("grab_add", { id, chosen, queue, later }),
  openCopy: (id: number) => invoke<void>("open_copy", { id }),
  phones: () => invoke<Phone[]>("phones"),
  phoneCode: () => invoke<string>("phone_code"),
  closePhoneCode: () => invoke<void>("close_phone_code"),
  removePhone: (id: string) => invoke<void>("remove_phone", { id }),
  notice: () => invoke<string | null>("notice"),
  start: (id: number) => invoke<void>("start", { id }),
  pause: (id: number) => invoke<void>("pause", { id }),
  remove: (id: number) => invoke<void>("remove", { id }),
  openFile: (id: number) => invoke<void>("open_file", { id }),
  showInFolder: (id: number) => invoke<void>("show_in_folder", { id }),
};
