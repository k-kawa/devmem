import { useApi } from "./hooks/useApi";
import { useStoredState } from "./hooks/useStoredState";
import { DEFAULT_FILTERS, type Filters } from "./lib/filters";
import { ContextHealth } from "./tabs/ContextHealth";
import { Overview } from "./tabs/Overview";
import { Struggles } from "./tabs/Struggles";
import { ToolsModels } from "./tabs/ToolsModels";

const TABS = [
  { id: "overview", label: "Overview", View: Overview },
  { id: "struggles", label: "Struggles", View: Struggles },
  { id: "context", label: "Context Health", View: ContextHealth },
  { id: "tools", label: "Tools & Models", View: ToolsModels },
] as const;
type TabId = (typeof TABS)[number]["id"];

const PRESETS = [7, 30, 90];

export function App() {
  const [tab, setTab] = useStoredState<TabId>("devmem.tab", "overview");
  const [filters, setFilters] = useStoredState<Filters>("devmem.filters", DEFAULT_FILTERS);
  const set = (f: Partial<Filters>) => setFilters((prev) => ({ ...prev, ...f }));
  const projects = useApi<string[]>("/api/projects");
  const { View } = TABS.find((t) => t.id === tab) ?? TABS[0];

  return (
    <>
      <header>
        <h1>
          devmem <small>コーディングエージェントの使い方の効率</small>
        </h1>
        {/* One filter row scopes every chart and table below it. */}
        <div className="filters" role="group" aria-label="絞り込み">
          <div className="segmented" role="group" aria-label="期間">
            {PRESETS.map((d) => (
              <button
                key={d}
                aria-pressed={!filters.from && !filters.to && filters.days === d}
                onClick={() => set({ days: d, from: null, to: null })}
              >
                {d}日
              </button>
            ))}
          </div>
          <label>
            から
            <input type="date" value={filters.from ?? ""} onChange={(e) => set({ from: e.target.value || null })} />
          </label>
          <label>
            まで
            <input type="date" value={filters.to ?? ""} onChange={(e) => set({ to: e.target.value || null })} />
          </label>
          <label>
            プロジェクト
            <select value={filters.project} onChange={(e) => set({ project: e.target.value })}>
              <option value="">すべて</option>
              {(projects.data ?? []).map((p) => (
                <option key={p}>{p}</option>
              ))}
            </select>
          </label>
          <label>
            粒度
            <select
              value={filters.granularity}
              onChange={(e) => set({ granularity: e.target.value as Filters["granularity"] })}
            >
              <option value="day">日</option>
              <option value="week">週</option>
            </select>
          </label>
          {projects.error && (
            <span className="error-text" role="alert">
              API に接続できません: {projects.error}
            </span>
          )}
        </div>
        <nav role="tablist">
          {TABS.map((t) => (
            <button key={t.id} role="tab" aria-selected={tab === t.id} onClick={() => setTab(t.id)}>
              {t.label}
            </button>
          ))}
        </nav>
      </header>
      <main>
        <View filters={filters} />
      </main>
    </>
  );
}
