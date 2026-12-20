/**
 * バックエンドからの進捗イベントを集約する（旧 UnifiedProgressManager の移植）
 *
 * - scan / rescan / thumbnail の各チャネルを受信し、統一オーバーレイ用の状態へ変換する
 * - 進捗の開始と完了はトーストにも流す。完了メッセージ（件数入り）は main 側が送るため
 *   ここでは文言を加工せず、`type` と `silent` に従って表示するだけにする
 * - rescan-progress は専用チャネルを持つため owner: true を正しく付与できるが、
 *   thumbnail-regen（全て再生成）・cleanup は thumbnail-progress を他の処理
 *   （通常のサムネイル生成・再スキャン後の自動生成）と共有しており、ここだけでは
 *   区別できない。「設定モーダルを閉じられない」という保証自体は、これら 4 操作
 *   すべてを実際にラップしている UiContext の scanLocked 側で担保している
 *   （SettingsModal の closeBlocked を参照）。hasOwners はそれを補完する表示用の値。
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import type { DeleteProgress, OperationProgress, ProgressEvent } from "../../../types/types";
import { useNotify } from "./NotificationContext";

export interface ProgressEntry {
  id: string;
  label: string;
  message: string;
  current: number;
  total: number;
  owner: boolean;
  completed: boolean;
  /** 最終更新時刻。完了イベントが来ない単発処理のスタイル検出に使う */
  updatedAt: number;
  /** 完了時刻。完了後 COMPLETE_REMOVE_DELAY_MS 経過で一覧から取り除く */
  completedAt?: number;
  /** 現在の対象内の進捗 */
  detailCurrent?: number;
  detailTotal?: number;
}

interface ProgressContextValue {
  entries: ProgressEntry[];
  /** オーナープログレスが 1 つでも生存しているか */
  hasOwners: boolean;
}

const ProgressContext = createContext<ProgressContextValue | null>(null);

const COMPLETE_REMOVE_DELAY_MS = 1000;
/**
 * この時間更新がない進行中エントリは完了扱いにする（done イベント欠落の保険）。
 * 大きな 4K 動画 1 本のサムネイル生成・ハッシュ計算などは進捗 tick の間隔が
 * 数秒〜十数秒空くことがあるため、それより十分長い値にする
 * （短すぎると処理継続中に「完了」と誤表示され、オーナーロックも早期解除されてしまう）。
 */
const STALE_AFTER_MS = 30000;

type ProgressChannel =
  | "scan-progress"
  | "watch-progress"
  | "rescan-progress"
  | "thumbnail-progress"
  | "delete-progress"
  | "container-check-progress"
  | "container-convert-progress";

type IncomingProgress = ProgressEvent | DeleteProgress | OperationProgress;

interface ChannelBinding {
  id: string;
  label: string;
  owner: boolean;
}

function resolveThumbnailBinding(entries: ProgressEntry[]): ChannelBinding {
  // 設定画面からのサムネイル再生成が進行中ならそちらを優先
  const regen = entries.find(
    (entry) => entry.id === "settings-thumbnail-regen" && !entry.completed,
  );
  if (regen) {
    return { id: regen.id, label: regen.label, owner: true };
  }
  return { id: "thumbnail-progress", label: "サムネイルを生成中", owner: false };
}

function bindingFor(
  channel: ProgressChannel,
  entries: ProgressEntry[],
): ChannelBinding {
  switch (channel) {
    case "scan-progress":
      return { id: "scan-progress", label: "ディレクトリをスキャン中", owner: false };
    case "watch-progress":
      return { id: "watch-progress", label: "ライブラリを更新中", owner: false };
    case "rescan-progress":
      return { id: "settings-rescan-all", label: "全ての動画を再スキャン中", owner: true };
    case "thumbnail-progress":
      return resolveThumbnailBinding(entries);
    case "delete-progress":
      return { id: "delete-progress", label: "動画を削除中", owner: false };
    case "container-check-progress":
      return { id: "container-check-progress", label: "内蔵再生可否を確認中", owner: false };
    case "container-convert-progress":
      return { id: "container-convert-progress", label: "MP4 に変換中", owner: true };
  }
}

function normalizeProgressEvent(
  channel: ProgressChannel,
  data: IncomingProgress,
): ProgressEvent {
  if (channel === "container-check-progress" || channel === "container-convert-progress") {
    const operationProgress = data as OperationProgress;
    if (operationProgress.completed) {
      return {
        kind: "done",
        message: operationProgress.message,
        type: operationProgress.type,
        silent: operationProgress.silent ?? true,
      };
    }
    return {
      kind: "progress",
      current: operationProgress.current,
      total: operationProgress.total,
      message: operationProgress.message,
      silent: operationProgress.silent ?? true,
      detailCurrent: operationProgress.detailCurrent,
      detailTotal: operationProgress.detailTotal,
    };
  }
  if (channel !== "delete-progress") return data as ProgressEvent;

  const deleteProgress = data as DeleteProgress;
  if (deleteProgress.completed) {
    return {
      kind: "done",
      message: deleteProgress.message ?? "動画の削除が完了しました",
      // 完了通知は削除を開始した画面側の結果通知に任せる。
      silent: true,
    };
  }
  return {
    kind: "progress",
    current: deleteProgress.current,
    total: deleteProgress.total,
    message:
      deleteProgress.message ??
      `動画を削除中 (${deleteProgress.current}/${deleteProgress.total})`,
    detailCurrent: deleteProgress.detailCurrent,
    detailTotal: deleteProgress.detailTotal,
    // バックグラウンド処理の進捗はトーストを連続表示しない。
    silent: true,
  };
}

function applyEvent(
  previous: ProgressEntry[],
  channel: ProgressChannel,
  event: ProgressEvent,
): ProgressEntry[] {
  const now = Date.now();
  const binding = bindingFor(channel, previous);

  if (event.kind === "progress") {
    const message = event.message ?? `${binding.label} (${event.current}/${event.total})`;
    const existing = previous.find((entry) => entry.id === binding.id);
    if (!existing) {
      return [
        ...previous,
        {
          id: binding.id,
          label: binding.label,
          message,
          current: event.current,
          total: event.total,
          owner: binding.owner,
          completed: false,
          updatedAt: now,
          detailCurrent: event.detailCurrent,
          detailTotal: event.detailTotal,
        },
      ];
    }
    return previous.map((entry) =>
      entry.id === binding.id
        ? {
            ...entry,
            total: event.total,
            current: event.current,
            message,
            completed: false,
            updatedAt: now,
            detailCurrent: event.detailCurrent,
            detailTotal: event.detailTotal,
          }
        : entry,
    );
  }

  // kind === "done"
  const existing = previous.find((entry) => entry.id === binding.id && !entry.completed);
  if (!existing) {
    // 表示対象にならない完了（何もしなかった no-op など）はエントリを作らない
    if (event.silent) return previous;
    // プログレス未登録なら一時的に作って即完了扱い（旧挙動）
    return [
      ...previous.filter((entry) => entry.id !== binding.id),
      {
        id: binding.id,
        label: binding.label,
        message: event.message,
        current: 1,
        total: 1,
        owner: false,
        completed: true,
        updatedAt: now,
        completedAt: now,
      },
    ];
  }
  return previous.map((entry) =>
    entry.id === binding.id
      ? { ...entry, current: entry.total, completed: true, completedAt: now }
      : entry,
  );
}

export function ProgressProvider({ children }: { children: ReactNode }) {
  const { notify } = useNotify();
  const [entries, setEntries] = useState<ProgressEntry[]>([]);
  /**
   * entries のミラー。IPC イベント受信時に「開始済みか」を同期的に判定するために使う。
   * イベント処理時に状態と一緒に更新するため、連続イベントでも開始判定を誤らない
   */
  const entriesRef = useRef<ProgressEntry[]>([]);
  /**
   * 開始トーストを表示済みの操作 id。
   * 30 秒間イベントが無いとエントリが stale 扱いで完了・除去されるため、
   * エントリの有無だけで判定すると同じ操作でトーストが再表示されてしまう。
   * 操作の完了（done）でのみ解除する。
   */
  const notifiedRef = useRef<Set<string>>(new Set());

  const updateEntries = useCallback(
    (updater: (current: ProgressEntry[]) => ProgressEntry[]) => {
      // entriesRef を唯一の真実源にして同期的に更新する。
      // setState の updater 内で ref を書き換えると、IPC イベントと
      // 定期チェックの更新順序が入れ替わったときに不整合になる。
      const current = entriesRef.current;
      const next = updater(current);
      if (next === current) return;
      entriesRef.current = next;
      setEntries(next);
    },
    [],
  );

  useEffect(() => {
    const api = window.backendAPI;

    const handle = (channel: ProgressChannel, data: IncomingProgress): void => {
      const event = normalizeProgressEvent(channel, data);
      const previous = entriesRef.current;
      const binding = bindingFor(channel, previous);
      // 進行中のエントリがまだ無ければ、この progress イベントが操作の開始
      const isNewOperation = !previous.some(
        (entry) => entry.id === binding.id && !entry.completed,
      );

      if (!event.silent) {
        if (event.kind === "progress" && isNewOperation) {
          if (!notifiedRef.current.has(binding.id)) {
            notifiedRef.current.add(binding.id);
            notify(
              event.message ?? `${binding.label} (${event.current}/${event.total})`,
              "info",
            );
          }
        } else if (event.kind === "done") {
          notify(event.message, event.type ?? "success");
        }
      }
      // 完了した操作は次の開始トーストを許可する（silent 完了でも解除する）
      if (event.kind === "done") {
        notifiedRef.current.delete(binding.id);
      }

      // 連続イベントで開始判定を誤らないよう、状態と ref を同期的に進める
      updateEntries((current) => applyEvent(current, channel, event));
    };

    const onScan = (data: ProgressEvent): void =>
      handle("scan-progress", data);
    const onWatch = (data: ProgressEvent): void =>
      handle("watch-progress", data);
    const onRescan = (data: ProgressEvent): void =>
      handle("rescan-progress", data);
    const onThumbnail = (data: ProgressEvent): void =>
      handle("thumbnail-progress", data);
    const onDelete = (data: DeleteProgress): void =>
      handle("delete-progress", data);
    const onContainerCheck = (data: OperationProgress): void =>
      handle("container-check-progress", data);
    const onContainerConvert = (data: OperationProgress): void =>
      handle("container-convert-progress", data);

    api.onScanProgress(onScan);
    api.onWatchProgress(onWatch);
    api.onRescanProgress(onRescan);
    api.onThumbnailProgress(onThumbnail);
    api.onDeleteProgress(onDelete);
    api.onContainerCheckProgress(onContainerCheck);
    api.onContainerConvertProgress(onContainerConvert);
    // StrictMode の二重マウントで登録が重複しリスナーがリークするのを防ぐため、
    // 他のプログレスチャネルと同様にアンマウント時に必ず解除する。
    return () => {
      api.offScanProgress(onScan);
      api.offWatchProgress(onWatch);
      api.offRescanProgress(onRescan);
      api.offThumbnailProgress(onThumbnail);
      api.offDeleteProgress(onDelete);
      api.offContainerCheckProgress(onContainerCheck);
      api.offContainerConvertProgress(onContainerConvert);
    };
  }, [notify, updateEntries]);

  // 完了エントリの遅延除去 + スタイル（長時間更新なし）エントリの自動完了
  useEffect(() => {
    const timer = window.setInterval(() => {
      const now = Date.now();
      updateEntries((current) => {
        let changed = false;
        const next = current
          .map((entry) => {
            // done イベントを欠いた単発処理を完了扱いにする
            if (!entry.completed && now - entry.updatedAt > STALE_AFTER_MS) {
              changed = true;
              return { ...entry, completed: true, current: entry.total, completedAt: now };
            }
            return entry;
          })
          .filter((entry) => {
            if (entry.completed && entry.completedAt !== undefined) {
              if (now - entry.completedAt >= COMPLETE_REMOVE_DELAY_MS) {
                changed = true;
                return false;
              }
            }
            return true;
          });
        return changed ? next : current;
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [updateEntries]);

  const value = useMemo<ProgressContextValue>(
    () => ({
      entries,
      hasOwners: entries.some((entry) => entry.owner && !entry.completed),
    }),
    [entries],
  );

  return <ProgressContext.Provider value={value}>{children}</ProgressContext.Provider>;
}

export function useProgress(): ProgressContextValue {
  const ctx = useContext(ProgressContext);
  if (!ctx) throw new Error("useProgress must be used within ProgressProvider");
  return ctx;
}
