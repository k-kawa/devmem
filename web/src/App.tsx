import { useApi } from "./hooks/useApi";
import { useStoredState } from "./hooks/useStoredState";
import { useI18n, type Lang } from "./i18n";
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
  const { t, lang, setLang } = useI18n();
  const [tab, setTab] = useStoredState<TabId>("devmem.tab", "overview");
  const [filters, setFilters] = useStoredState<Filters>("devmem.filters", DEFAULT_FILTERS);
  const set = (f: Partial<Filters>) => setFilters((prev) => ({ ...prev, ...f }));
  const projects = useApi<string[]>("/api/projects");
  const { View } = TABS.find((t) => t.id === tab) ?? TABS[0];

  return (
    <>
      <header>
        <h1>
          devmem <small>{t.appSubtitle}</small>
        </h1>
        {/* One filter row scopes every chart and table below it. */}
        <div className="filters" role="group" aria-label={t.filters}>
          <div className="segmented" role="group" aria-label={t.period}>
            {PRESETS.map((d) => (
              <button
                key={d}
                aria-pressed={!filters.from && !filters.to && filters.days === d}
                onClick={() => set({ days: d, from: null, to: null })}
              >
                {t.days(d)}
              </button>
            ))}
          </div>
          <label>
            {t.from}
            <input type="date" value={filters.from ?? ""} onChange={(e) => set({ from: e.target.value || null })} />
          </label>
          <label>
            {t.to}
            <input type="date" value={filters.to ?? ""} onChange={(e) => set({ to: e.target.value || null })} />
          </label>
          <label>
            {t.project}
            <select value={filters.project} onChange={(e) => set({ project: e.target.value })}>
              <option value="">{t.allProjects}</option>
              {(projects.data ?? []).map((p) => (
                <option key={p}>{p}</option>
              ))}
            </select>
          </label>
          <label>
            {t.granularity}
            <select
              value={filters.granularity}
              onChange={(e) => set({ granularity: e.target.value as Filters["granularity"] })}
            >
              <option value="day">{t.day}</option>
              <option value="week">{t.week}</option>
            </select>
          </label>
          <label className="lang">
            {t.language}
            <select value={lang} onChange={(e) => setLang(e.target.value as Lang)}>
              <option value="en">English</option>
              <option value="ja">日本語</option>
            </select>
          </label>
          {projects.error && (
            <span className="error-text" role="alert">
              {t.apiError(projects.error)}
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
