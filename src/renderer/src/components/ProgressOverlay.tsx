/**
 * 統一進捗オーバーレイ（旧 UnifiedProgressManager のモーダル部分）
 * 画面下部に進行中タスクの一覧を表示する。
 */
import { useProgress } from "../state/ProgressContext";

function percent(
  current: number,
  total: number,
  detailCurrent?: number,
  detailTotal?: number,
): number {
  if (total <= 0) return 0;
  const detailProgress =
    detailCurrent !== undefined && detailTotal !== undefined && detailTotal > 0
      ? Math.min(1, Math.max(0, detailCurrent / detailTotal))
      : 0;
  return Math.min(100, Math.round(((current + detailProgress) / total) * 100));
}

export function ProgressOverlay() {
  const { entries } = useProgress();
  if (entries.length === 0) return null;

  return (
    <div id="unifiedProgressModal" className="unified-progress-modal">
      <div className="progress-list">
        {entries.map((entry) => {
          // 分母が未確定（走査中など）のエントリは不定形バーで進行中を示す。
          // total=0 のときの current は発見件数として扱う。
          const indeterminate = !entry.completed && entry.total <= 0;
          const pct = entry.completed
            ? 100
            : percent(entry.current, entry.total, entry.detailCurrent, entry.detailTotal);
          const progressLabel = indeterminate
            ? entry.current > 0
              ? `${entry.current.toLocaleString()} 件`
              : "確認中"
            : `${pct}%`;
          return (
            <div
              key={entry.id}
              id={`progress-item-${entry.id}`}
              className={`progress-item${entry.completed ? " completed" : ""}`}
            >
              <div className="progress-message">
                {!entry.completed && (
                  <span className="progress-spinner" aria-hidden="true" />
                )}
                {entry.completed ? `${entry.label} - 完了` : entry.message}
              </div>
              <div className="progress-bar-wrapper">
                <div
                  className={`progress-bar${indeterminate ? " indeterminate" : ""}`}
                  style={indeterminate ? undefined : { width: `${pct}%` }}
                />
              </div>
              <div className="progress-percentage">{progressLabel}</div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
