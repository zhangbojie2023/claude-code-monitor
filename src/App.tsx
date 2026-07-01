import { useEffect, useState, useMemo } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { XIcon } from "./icons";

type SessionStatus =
  | "startup"
  | "running"
  | "waiting"
  | "error";

interface Session {
  session_id: string;
  pid: number;
  cwd: string;
  project_name: string;
  started_at: number; // ms epoch
  updated_at: number; // ms epoch
  status: SessionStatus;
  last_message: string;
  kind: string;
  entrypoint: string;
}

function lightAnimClass(color: "red" | "yellow" | "green", status: SessionStatus): string {
  if (status === "startup") return `flash-${color}`;
  switch (color) {
    case "red":
      return status === "error" ? "on" : "";
    case "yellow":
      return status === "waiting" ? "on" : "";
    case "green":
      if (status === "running") return "breathe";
      return "";
  }
}

function TrafficLights({ status }: { status: SessionStatus }) {
  return (
    <div className="lights">
      <div className={`light red ${lightAnimClass("red", status)}`} />
      <div className={`light yellow ${lightAnimClass("yellow", status)}`} />
      <div className={`light green ${lightAnimClass("green", status)}`} />
    </div>
  );
}

function timeSince(ms: number): { text: string; cls: string } {
  if (!ms || Number.isNaN(ms)) return { text: "", cls: "" };
  const sec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (sec < 60) return { text: `${sec}s`, cls: "" };
  if (sec < 3600) {
    const min = Math.floor(sec / 60);
    if (min >= 15) return { text: `${min}m`, cls: "critical" };
    if (min >= 5) return { text: `${min}m`, cls: "warn" };
    return { text: `${min}m`, cls: "" };
  }
  return { text: `${Math.floor(sec / 3600)}h`, cls: "critical" };
}

const statusIcon: Record<SessionStatus, string> = {
  running: "\u{1F504}",
  waiting: "\u{23F8}\u{FE0F}",
  error: "\u{274C}",
  startup: "\u{2728}",
};

export default function App() {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [now, setNow] = useState(Date.now());
  const [enteringPids, setEnteringPids] = useState<Set<number>>(new Set());

  const handleDrag = async (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest("button")) return;
    try {
      await getCurrentWindow().startDragging();
    } catch {
      // ignore
    }
  };

  useEffect(() => {
    invoke<Session[]>("list_sessions")
      .then(setSessions)
      .catch((e) => console.error("list_sessions failed", e));

    const unlisten: Promise<UnlistenFn> = listen<Session[]>("session-update-all", (e) => {
      const next = e.payload ?? [];
      setSessions((prev) => {
        const prevPids = new Set(prev.map((s) => s.pid));
        const newPids = new Set<number>();
        for (const s of next) {
          if (!prevPids.has(s.pid)) newPids.add(s.pid);
        }
        if (newPids.size > 0) {
          setEnteringPids((prev) => {
            const next = new Set(prev);
            for (const pid of newPids) next.add(pid);
            return next;
          });
        }
        return next;
      });
    });

    return () => {
      unlisten.then((f) => f()).catch(() => {});
    };
  }, []);

  // tick every 5s so "updated Xs ago" stays fresh
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 5000);
    return () => clearInterval(t);
  }, []);
  void now;

  // clear entering flag after animation
  useEffect(() => {
    if (enteringPids.size === 0) return;
    const t = setTimeout(() => setEnteringPids(new Set()), 300);
    return () => clearTimeout(t);
  }, [sessions, enteringPids]);

  const closeApp = async () => {
    try {
      await getCurrentWindow().close();
    } catch (e) {
      console.error("close failed", e);
    }
  };

  const sorted = useMemo(
    () => [...sessions].sort((a, b) => a.started_at - b.started_at),
    [sessions],
  );

  return (
    <div className="container" onMouseDown={handleDrag}>
      <div className="header" data-tauri-drag-region>
        <div className="title" data-tauri-drag-region>
          <span>Claude Code Monitor</span>
          <span className="count">{sorted.length}</span>
        </div>
        <div
          className="actions"
          onMouseDown={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="close"
            onClick={closeApp}
            aria-label="关闭"
            title="关闭"
          >
            <XIcon />
          </button>
        </div>
      </div>
      {sorted.length === 0 && (
        <div className="empty">
          <div className="empty-dot" />
          <div className="empty-main">No active sessions</div>
          <div className="empty-sub">Start a Claude Code session to see it here</div>
        </div>
      )}
      {sorted.map((s) => {
        const { text: ageText, cls: ageCls } = timeSince(s.updated_at);
        return (
          <div
            className={`session-row ${enteringPids.has(s.pid) ? "entering" : ""}`}
            key={s.pid}
            data-status={s.status}
          >
            <TrafficLights status={s.status} />
            <div className="meta">
              <div className="project" title={s.cwd}>{s.project_name || "unknown"}</div>
              <div className="msg">{statusIcon[s.status]} {s.last_message}</div>
            </div>
            <div className={`age ${ageCls}`} title={`updated ${new Date(s.updated_at).toISOString()}`}>
              {ageText}
            </div>
          </div>
        );
      })}
    </div>
  );
}
