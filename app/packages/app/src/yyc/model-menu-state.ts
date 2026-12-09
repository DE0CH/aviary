import type { AgentModelDefinition } from "@getpaseo/protocol/agent-types";

/** The thinking levels in order, lowest first: `none` is thinking off, the rest are effort levels. */
export const LEVEL_ORDER = ["none", "low", "medium", "high", "xhigh", "max"] as const;

export interface MenuModel {
  id: string;
  label: string;
  /** The levels this model has, in LEVEL_ORDER. */
  levels: string[];
  /** The level a conversation starts on. */
  defaultLevel: string | null;
  isDefault: boolean;
  /** The agent program the model runs in ("claude" unless the model says otherwise). */
  harness: string;
}

/** The harness of a model that names none. */
export const DEFAULT_HARNESS = "claude";

/** Display order when a deployment offers models across more than one harness. */
export const HARNESS_ORDER = ["antigravity", "claude", "qwen"] as const;

export interface ModelGroup {
  harness: string;
  models: MenuModel[];
}

/** Groups `models` by harness in `HARNESS_ORDER` (any unknown harness appended in encounter order). */
export function groupModelsByHarness(models: readonly MenuModel[]): ModelGroup[] {
  const buckets = new Map<string, MenuModel[]>();
  for (const m of models) {
    const list = buckets.get(m.harness);
    if (list) list.push(m);
    else buckets.set(m.harness, [m]);
  }
  const ordered: ModelGroup[] = [];
  for (const h of HARNESS_ORDER) {
    const list = buckets.get(h);
    if (list && list.length > 0) {
      ordered.push({ harness: h, models: list });
      buckets.delete(h);
    }
  }
  for (const [h, list] of buckets) {
    if (list.length > 0) ordered.push({ harness: h, models: list });
  }
  return ordered;
}

/** Short 2-letter badge for a harness in the composer trigger when multiple harnesses exist. */
export function harnessBadge(harness: string): string {
  switch (harness) {
    case "antigravity":
      return "AG";
    case "claude":
      return "CC";
    case "qwen":
      return "QW";
    default:
      return harness.slice(0, 2).toUpperCase();
  }
}

export interface MenuState {
  models: MenuModel[];
  /** The chosen model: the one named when offered, else the default when none is named; null if the named model is unavailable. */
  model: MenuModel | null;
  /** Non-null when a conversation names a model id that is no longer in `models` (once `models` has loaded). */
  unavailableModelId: string | null;
  /**
   * The positions of the thinking row: every level any model of the list has. The row is the same for every model,
   * so choosing a model never moves a level; a level the chosen model lacks is disabled in place.
   */
  row: string[];
  /** The level in effect: the one named if the model has it, else the model's own. */
  level: string | null;
}

/** Human-readable name for a retired/unavailable model id, preferring server-provided metadata when present. */
export function formatUnavailableModelLabel(
  modelId: string,
  retired?: Readonly<Record<string, { label: string }>>,
): string {
  const known = retired?.[modelId]?.label?.trim();
  if (known) return known;
  const bare = modelId.includes("/") ? modelId.slice(modelId.lastIndexOf("/") + 1) : modelId;
  const formatted = bare
    .split(/[-_]+/)
    .filter(Boolean)
    .map((part) => (part.length > 0 ? part[0].toUpperCase() + part.slice(1) : part))
    .join(" ");
  return formatted || modelId;
}

function rank(level: string): number {
  const index = (LEVEL_ORDER as readonly string[]).indexOf(level);
  return index === -1 ? LEVEL_ORDER.length : index;
}

export function menuModels(models: readonly AgentModelDefinition[] | null | undefined): MenuModel[] {
  return (models ?? []).map((model) => {
    const levels = (model.thinkingOptions ?? []).map((option) => option.id);
    levels.sort((a, b) => rank(a) - rank(b));
    const own =
      model.defaultThinkingOptionId ?? model.thinkingOptions?.find((option) => option.isDefault)?.id ?? null;
    return {
      id: model.id,
      label: model.label || model.id,
      levels,
      defaultLevel: own !== null && levels.includes(own) ? own : null,
      isDefault: model.isDefault === true,
      harness: typeof model.metadata?.harness === "string" ? model.metadata.harness : DEFAULT_HARNESS,
    };
  });
}

export function menuState(
  models: MenuModel[],
  selectedModelId: string | null | undefined,
  selectedLevel: string | null | undefined,
): MenuState {
  const pickedId = selectedModelId?.trim() || null;
  const matched = pickedId ? (models.find((entry) => entry.id === pickedId) ?? null) : null;
  const unavailableModelId = pickedId && !matched && models.length > 0 ? pickedId : null;
  const model = unavailableModelId
    ? null
    : (matched ?? models.find((entry) => entry.isDefault) ?? models[0] ?? null);
  const row = [...new Set(models.flatMap((entry) => entry.levels))].sort((a, b) => rank(a) - rank(b));
  let level: string | null = null;
  if (model && model.levels.length > 0) {
    level = selectedLevel && model.levels.includes(selectedLevel) ? selectedLevel : model.defaultLevel;
  }
  return { models, model, unavailableModelId, row, level };
}

/** The menu's width when its levels need no more (and before their labels are measured). */
export const MENU_MIN_WIDTH = 272;
/** The room each side of a level's label, as a menu row's label has (its 8 px padding). */
export const LEVEL_LABEL_ROOM = 8;
/** A level cell's border, each side. */
export const LEVEL_CELL_BORDER = 1;
/** The track's padding around the cells, each side. */
export const LEVEL_TRACK_PADDING = 2;
/** The track's margin from the menu's edges, each side. */
export const LEVEL_TRACK_MARGIN = 8;
/** The gap kept between the menu and the window's edges, each side. */
const WINDOW_EDGE = 8;

/**
 * The menu's width: wide enough that every thinking cell holds the widest level label as it renders (`labelWidth`,
 * measured: it differs by language and font) with a menu row's room each side, since the cells are equal. Never
 * narrower than MENU_MIN_WIDTH and never wider than the window. `labelWidth` null: not measured yet.
 */
export function menuWidth(labelWidth: number | null, positions: number, windowWidth: number): number {
  const cell = (labelWidth ?? 0) + 2 * (LEVEL_LABEL_ROOM + LEVEL_CELL_BORDER);
  const row = positions * cell + 2 * (LEVEL_TRACK_PADDING + LEVEL_TRACK_MARGIN);
  const wanted = labelWidth === null ? MENU_MIN_WIDTH : Math.max(MENU_MIN_WIDTH, Math.ceil(row));
  return Math.min(wanted, Math.max(0, windowWidth - 2 * WINDOW_EDGE));
}

/**
 * Whether picking `toId` in a conversation on `fromId` moves it to another harness. The harnesses keep separate
 * sessions, so the conversation so far is carried over as a summary: the person is asked first.
 */
export function movesHarness(models: MenuModel[], fromId: string | null | undefined, toId: string): boolean {
  const from = menuState(models, fromId, null).model;
  const to = models.find((entry) => entry.id === toId);
  return from !== null && to !== undefined && from.harness !== to.harness;
}

/**
 * Whether picking `toId` switches away from the conversation's actual active harness (`admittedHarness` from server,
 * falling back to `fromModelId`'s harness when the server hasn't reported `admittedHarness`).
 * Comparing against `admittedHarness` ensures changing your mind back before sending does not ask again.
 */
export function movesHarnessFrom(
  models: MenuModel[],
  admittedHarness: string | null | undefined,
  fromModelId: string | null | undefined,
  toId: string,
): boolean {
  const to = models.find((entry) => entry.id === toId);
  if (!to) return false;
  const baseline = admittedHarness || menuState(models, fromModelId, null).model?.harness || null;
  return baseline !== null && baseline !== to.harness;
}

export interface PendingHarnessHandoff {
  fromHarness: string;
  toHarness: string;
  model: MenuModel;
}

/**
 * Server-derived pending harness handoff: non-null whenever a conversation with messages has picked a model on a
 * different harness than its last admitted turn (`admittedHarness`), surviving reloads and multi-device use.
 */
export function pendingHarnessHandoff(
  models: MenuModel[],
  admittedHarness: string | null | undefined,
  pickedModelId: string | null | undefined,
  hasMessages: boolean,
): PendingHarnessHandoff | null {
  if (!hasMessages || !admittedHarness) return null;
  const picked = menuState(models, pickedModelId, null).model;
  if (!picked || picked.harness === admittedHarness) return null;
  return { fromHarness: admittedHarness, toHarness: picked.harness, model: picked };
}

/** What a new conversation starts on: the default model at its own level. */
export function menuDefaults(models: MenuModel[]): { modelId: string | null; level: string | null } {
  const state = menuState(models, null, null);
  return { modelId: state.model?.id ?? null, level: state.level };
}

/** A conversation's model and level as the server has them. */
export interface ServerChoice {
  modelId: string | null | undefined;
  level: string | null | undefined;
}

/** A pick the person has just made that the server has not confirmed yet. */
export interface PendingPick {
  modelId?: string;
  level?: string | null;
}

/**
 * What the menu shows: the person's pick the moment they make it, the server's state otherwise. A pick is sent to the
 * server, which answers a moment later; showing only the server's state made a click look dead for that moment.
 */
export function shownChoice(server: ServerChoice, pending: PendingPick | null): ServerChoice {
  if (!pending) return server;
  return {
    modelId: pending.modelId ?? server.modelId,
    level: pending.level !== undefined ? pending.level : server.level,
  };
}

/** Whether the server's state has caught up with the pick (it is then let go). */
export function pickSettled(server: ServerChoice, pending: PendingPick): boolean {
  const modelDone = pending.modelId === undefined || pending.modelId === server.modelId;
  const levelDone = pending.level === undefined || (pending.level ?? null) === (server.level ?? null);
  return modelDone && levelDone;
}

/** The levels last picked, by model id. */
export type LevelsByModel = Readonly<Record<string, string>>;

/** The level a model is used at: the one last picked for it if it still has it, else its own. */
export function levelForModel(model: MenuModel, remembered: LevelsByModel): string | null {
  if (model.levels.length === 0) return null;
  const last = remembered[model.id];
  return last && model.levels.includes(last) ? last : model.defaultLevel;
}

export function rememberLevel(remembered: LevelsByModel, modelId: string, level: string): LevelsByModel {
  return { ...remembered, [modelId]: level };
}

/**
 * The model of the reply that is running, when it is not the conversation's (picked) model: a model picked during a
 * reply is the next reply's, so until this one ends the menu shows both (Deyao, 2026-11-16: "Fable 5.2 → Opus 5.5").
 * `runtimeModelId` is the server's word for the running reply's model. Null: nothing runs, or one model.
 */
export function runningModel(
  models: MenuModel[],
  running: boolean,
  runtimeModelId: string | null | undefined,
  shownModelId: string | null | undefined,
): MenuModel | null {
  if (!running || !runtimeModelId) return null;
  const shown = menuState(models, shownModelId, null).model;
  if (!shown || shown.id === runtimeModelId) return null;
  return models.find((entry) => entry.id === runtimeModelId) ?? null;
}
