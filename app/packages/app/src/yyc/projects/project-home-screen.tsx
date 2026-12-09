/**
 * Option 1 Chat-Native Unified Project Home (`/projects/[id]`, lazy-loaded via `screens/lazy-screens.tsx`).
 * Matches normal chat width (`theme.contentMaxWidth` = 820px), typography (`theme.fontSize.content` = 15px,
 * `theme.fontSize.base` = 14px, `density.rowHeight` = 36/44px), and embeds the real YYC `<Composer />`
 * (attachments, model picker, drag-drop built in) plus:
 * - Formatted Markdown viewer & inline editor for `AI 記憶 (MEMORY.md)` and `專案指示 (AGENTS.md)`.
 * - Resumable chunked `tus-js-client` upload queue (`ProjectUploadManager`) with pause/resume/cancel & offline recovery.
 * - Project Snapshot Share button (`ProjectShareSheet` -> `/p/<shareId>`).
 * - Project conversation history list.
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Platform,
  Pressable,
  ScrollView,
  Text,
  TextInput,
  View,
} from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { openServerFile } from "@/yyc/open-file";
import { router, useLocalSearchParams, type Href } from "expo-router";
import { useIsFocused } from "expo-router/react-navigation";
import {
  Check,
  Download,
  FileText,
  Folder,
  Lock,
  MessageSquare,
  Pause,
  Pencil,
  Play,
  Share2,
  Trash2,
  Upload,
  X,
} from "lucide-react-native";
import { CompactHeader } from "@/components/headers/compact-header";
import { ScreenHeader } from "@/components/headers/screen-header";
import { FloatingHeaderLayout } from "@/components/floating-header";
import { MarkdownRenderer } from "@/components/markdown/lazy-renderer";
import {
  ComposerEditingScope,
  WorkspaceComposerEditingSessionsProvider,
} from "@/composer/editing-session";
import { useIsCompactFormFactor } from "@/constants/layout";
import { NewWorkspaceScreen } from "@/screens/new-workspace-screen";
import { buildNewWorkspaceDraftKey, generateDraftId } from "@/stores/draft-keys";
import { openWorkspaceFromList } from "@/stores/navigation-active-workspace-store";
import { useSessionStore } from "@/stores/session-store";
import { density, SIDEBAR_ROW_LINE_HEIGHT } from "@/styles/density";
import type { Theme } from "@/styles/theme";
import { confirmDialog } from "@/utils/confirm-dialog";
import { useSharingAvailable } from "@/yyc/me";
import { buildDeleteProjectConfirm } from "./project-lifecycle";
import {
  deleteProjectFile,
  listProjectFiles,
  projectFileRawUrl,
  projectTusEndpoint,
  readProjectTextFile,
  writeProjectTextFile,
  type ProjectFileEntry,
} from "./projects-api";
import { ProjectShareSheet } from "./project-share-sheet";
import { useProjectsStore } from "./projects-store";
import { ProjectUploadManager, type ProjectUploadItem } from "./project-upload-queue";

const ThemedFolder = withUnistyles(Folder);
const ThemedLock = withUnistyles(Lock);
const ThemedPencil = withUnistyles(Pencil);
const ThemedShare2 = withUnistyles(Share2);
const ThemedTrash2 = withUnistyles(Trash2);
const ThemedCheck = withUnistyles(Check);
const ThemedX = withUnistyles(X);
const ThemedUpload = withUnistyles(Upload);
const ThemedFileText = withUnistyles(FileText);
const ThemedDownload = withUnistyles(Download);
const ThemedMessageSquare = withUnistyles(MessageSquare);
const ThemedPause = withUnistyles(Pause);
const ThemedPlay = withUnistyles(Play);

const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const fgColor = (theme: Theme) => ({ color: theme.colors.foreground });
const dangerColor = (theme: Theme) => ({ color: theme.colors.statusDanger });

type DocTab = "MEMORY.md" | "AGENTS.md";

function formatBytes(size: number | null): string {
  if (size == null || size < 0) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  if (size < 1024 * 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} MB`;
  return `${(size / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function uploadStatusLabel(item: ProjectUploadItem): string {
  const pct =
    item.totalBytes > 0 ? Math.min(100, Math.round((item.uploadedBytes / item.totalBytes) * 100)) : 0;
  if (item.status === "done") return `${formatBytes(item.totalBytes)} · 已完成`;
  if (item.status === "waiting_network") {
    return `${formatBytes(item.uploadedBytes)} / ${formatBytes(item.totalBytes)} (${pct}%) · 網路中斷，恢復連線後自動續傳`;
  }
  if (item.status === "retrying") {
    return `${formatBytes(item.uploadedBytes)} / ${formatBytes(item.totalBytes)} (${pct}%) · 網路不穩，自動重試中 (#${item.retryCount})…`;
  }
  if (item.status === "paused") {
    return `${formatBytes(item.uploadedBytes)} / ${formatBytes(item.totalBytes)} (${pct}%) · 已暫停`;
  }
  if (item.status === "error") {
    return `${item.error ?? "上載失敗"} · 按繼續從原進度重試`;
  }
  const speed = item.speedBps > 0 ? ` · ${formatBytes(item.speedBps)}/s` : "";
  return `${formatBytes(item.uploadedBytes)} / ${formatBytes(item.totalBytes)} (${pct}%)${speed}`;
}

export function ProjectHomeScreen() {
  const params = useLocalSearchParams<{ id?: string }>();
  const projectId = typeof params.id === "string" ? params.id : "";
  const compact = useIsCompactFormFactor();
  const sharingAvailable = useSharingAvailable();

  const projects = useProjectsStore((s) => s.projects);
  const loaded = useProjectsStore((s) => s.loaded);
  const refresh = useProjectsStore((s) => s.refresh);
  const renameProject = useProjectsStore((s) => s.rename);
  const removeProject = useProjectsStore((s) => s.remove);
  const memoryRevision = useProjectsStore((s) => s.memoryRevision);

  const sessions = useSessionStore((s) => s.sessions);

  const project = useMemo(
    () => projects.find((p) => p.id === projectId) ?? null,
    [projectId, projects],
  );

  const projectChats = useMemo(() => {
    const out: Array<{
      serverId: string;
      workspaceId: string;
      title: string;
      updatedMs: number;
    }> = [];
    for (const [serverId, session] of Object.entries(sessions)) {
      for (const ws of session.workspaces.values()) {
        if (ws.aviaryProjectId !== projectId || ws.archivingAt) continue;
        const ts =
          ws.lastUserMessageAt?.getTime() ??
          ws.createdAt?.getTime() ??
          ws.statusEnteredAt?.getTime() ??
          0;
        out.push({
          serverId,
          workspaceId: ws.id,
          title: ws.title || ws.name || "新對話",
          updatedMs: ts,
        });
      }
    }
    out.sort((a, b) => b.updatedMs - a.updatedMs);
    return out;
  }, [projectId, sessions]);

  const [tab, setTab] = useState<DocTab>("MEMORY.md");
  const [memoryText, setMemoryText] = useState("");
  const [agentsText, setAgentsText] = useState("");
  const [files, setFiles] = useState<ProjectFileEntry[]>([]);
  const [loadingFiles, setLoadingFiles] = useState(false);
  const [editingDoc, setEditingDoc] = useState(false);
  const [docDraft, setDocDraft] = useState("");
  const [savingDoc, setSavingDoc] = useState(false);

  const [renaming, setRenaming] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [shareOpen, setShareOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [uploadItems, setUploadItems] = useState<ProjectUploadItem[]>([]);
  const [isOffline, setIsOffline] = useState(false);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const uploadManagerRef = useRef<ProjectUploadManager | null>(null);

  useEffect(() => {
    if (!loaded) void refresh();
  }, [loaded, refresh]);

  const loadFiles = useCallback(async () => {
    if (!projectId) return;
    setLoadingFiles(true);
    setError(null);
    try {
      const listing = await listProjectFiles(projectId);
      const hasMemory = listing.entries.some((e) => e.name === "MEMORY.md" && e.type === "file");
      const hasAgents = listing.entries.some((e) => e.name === "AGENTS.md" && e.type === "file");
      const [mem, agents] = await Promise.all([
        hasMemory ? readProjectTextFile(projectId, "MEMORY.md") : Promise.resolve(null),
        hasAgents ? readProjectTextFile(projectId, "AGENTS.md") : Promise.resolve(null),
      ]);
      setMemoryText(mem ?? "");
      setAgentsText(agents ?? "");
      setFiles(listing.entries);
    } catch (e) {
      setError(e instanceof Error ? e.message : "未能載入專案內容");
    } finally {
      setLoadingFiles(false);
    }
  }, [projectId]);

  useEffect(() => {
    void loadFiles();
  }, [loadFiles, memoryRevision]);

  // Create per-project tus resumable upload manager & wire browser offline/online auto-recovery
  useEffect(() => {
    if (!projectId) return;
    const mgr = new ProjectUploadManager({
      projectId,
      endpoint: projectTusEndpoint(projectId),
      onChange: (items) => setUploadItems(items),
      onFileCompleted: () => {
        void loadFiles();
      },
    });
    uploadManagerRef.current = mgr;
    setUploadItems([]);

    if (Platform.OS === "web" && typeof window !== "undefined") {
      setIsOffline(typeof navigator !== "undefined" && navigator.onLine === false);
      const onOffline = () => {
        setIsOffline(true);
        void mgr.handleOffline();
      };
      const onOnline = () => {
        setIsOffline(false);
        mgr.handleOnline();
      };
      window.addEventListener("offline", onOffline);
      window.addEventListener("online", onOnline);
      return () => {
        window.removeEventListener("offline", onOffline);
        window.removeEventListener("online", onOnline);
      };
    }
    return undefined;
  }, [loadFiles, projectId]);

  const activeDocText = tab === "MEMORY.md" ? memoryText : agentsText;
  const visibleFiles = useMemo(
    () => files.filter((f) => f.name !== "MEMORY.md" && f.name !== "AGENTS.md"),
    [files],
  );
  const activeUploads = useMemo(
    () => uploadItems.filter((item) => item.status !== "done"),
    [uploadItems],
  );

  const handleSaveDoc = async () => {
    if (!projectId) return;
    setSavingDoc(true);
    setError(null);
    try {
      await writeProjectTextFile(projectId, tab, docDraft);
      if (tab === "MEMORY.md") setMemoryText(docDraft);
      else setAgentsText(docDraft);
      setEditingDoc(false);
      await loadFiles();
    } catch (e) {
      setError(e instanceof Error ? e.message : "儲存失敗");
    } finally {
      setSavingDoc(false);
    }
  };

  const handleWebFileChange = (event: React.ChangeEvent<HTMLInputElement>) => {
    const selected = Array.from(event.target.files ?? []);
    event.target.value = "";
    if (selected.length === 0 || !uploadManagerRef.current) return;
    setError(null);
    for (const file of selected) {
      uploadManagerRef.current.enqueue(file, file.name);
    }
  };

  const handleDeleteFile = async (name: string) => {
    if (!projectId) return;
    setError(null);
    try {
      await deleteProjectFile(projectId, name);
      setFiles((prev) => prev.filter((f) => f.name !== name));
    } catch (e) {
      setError(e instanceof Error ? e.message : "刪除失敗");
    }
  };

  const handleRenameSubmit = async () => {
    const trimmed = nameDraft.trim();
    if (!projectId || !trimmed) {
      setRenaming(false);
      return;
    }
    setError(null);
    try {
      await renameProject(projectId, trimmed);
      setRenaming(false);
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法更改名稱");
    }
  };

  const handleDeleteProject = async () => {
    if (!project) return;
    const ok = await confirmDialog(buildDeleteProjectConfirm(project));
    if (!ok) return;
    try {
      await removeProject(project.id);
      router.replace("/new" as Href);
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法刪除專案");
    }
  };

  // Every visit to a project page gets its own fresh draftId so starting a 2nd/3rd session
  // never collides with a previous conversation's idempotencyKey or creationResult.
  const isFocused = useIsFocused();
  const [composerDraftId, setComposerDraftId] = useState(() => generateDraftId());
  const prevFocusedRef = useRef(isFocused);
  const prevProjectIdRef = useRef(projectId);
  useEffect(() => {
    const projectChanged = prevProjectIdRef.current !== projectId;
    const refocused = isFocused && !prevFocusedRef.current;
    prevProjectIdRef.current = projectId;
    prevFocusedRef.current = isFocused;
    if (projectChanged || refocused) {
      setComposerDraftId(generateDraftId());
    }
  }, [isFocused, projectId]);

  const draftKey = buildNewWorkspaceDraftKey(composerDraftId);
  const sessionTabIds = useMemo(() => [draftKey], [draftKey]);

  const title = project?.name ?? "專案";

  const header = compact ? (
    <CompactHeader navigation="menu" title={title} titleTestID="project-home-title" />
  ) : (
    <ScreenHeader
      framed
      left={
        <View style={styles.headerLeft}>
          <ThemedFolder size={17} uniProps={mutedColor} />
          {renaming ? (
            <View style={styles.renameRow}>
              <TextInput
                testID="project-home-rename-input"
                value={nameDraft}
                onChangeText={setNameDraft}
                autoFocus
                onSubmitEditing={() => void handleRenameSubmit()}
                style={styles.renameInput}
              />
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="確認改名"
                onPress={() => void handleRenameSubmit()}
                style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
              >
                <ThemedCheck size={15} uniProps={fgColor} />
              </Pressable>
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="取消改名"
                onPress={() => setRenaming(false)}
                style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
              >
                <ThemedX size={15} uniProps={mutedColor} />
              </Pressable>
            </View>
          ) : (
            <Text style={styles.headerTitle} numberOfLines={1} testID="project-home-title">
              {title}
            </Text>
          )}
        </View>
      }
      right={
        project ? (
          <View style={styles.headerActions}>
            {sharingAvailable ? (
              <Pressable
                testID="project-home-share-btn"
                accessibilityRole="button"
                accessibilityLabel="分享專案"
                onPress={() => setShareOpen(true)}
                style={({ hovered, pressed }) => [
                  styles.iconBtn,
                  hovered && styles.btnHovered,
                  pressed && styles.pressed,
                ]}
              >
                <ThemedShare2 size={15} uniProps={mutedColor} />
              </Pressable>
            ) : null}
            <Pressable
              testID="project-home-rename-btn"
              accessibilityRole="button"
              accessibilityLabel="重新命名專案"
              onPress={() => {
                setNameDraft(project.name);
                setRenaming(true);
              }}
              style={({ hovered, pressed }) => [
                styles.iconBtn,
                hovered && styles.btnHovered,
                pressed && styles.pressed,
              ]}
            >
              <ThemedPencil size={15} uniProps={mutedColor} />
            </Pressable>
            <Pressable
              testID="project-home-delete-btn"
              accessibilityRole="button"
              accessibilityLabel="刪除專案"
              onPress={() => void handleDeleteProject()}
              style={({ hovered, pressed }) => [
                styles.iconBtn,
                hovered && styles.btnHovered,
                pressed && styles.pressed,
              ]}
            >
              <ThemedTrash2 size={15} uniProps={dangerColor} />
            </Pressable>
          </View>
        ) : null
      }
    />
  );

  return (
    <View style={styles.screen} testID="project-home-screen">
      <FloatingHeaderLayout header={header} floating={compact}>
        {(topOverlayInset) => (
          <ScrollView
            style={styles.scroll}
            contentContainerStyle={[
              styles.content,
              { paddingTop: topOverlayInset + 24 },
            ]}
          >
            <View style={styles.container}>
              {error ? (
                <View style={styles.errorBanner}>
                  <Text style={styles.errorText}>{error}</Text>
                </View>
              ) : null}

              {/* Hero title matching chat typography */}
              <View style={styles.heroBlock}>
                <View style={styles.heroTitleRow}>
                  {project?.isolated ? (
                    <ThemedLock size={20} uniProps={mutedColor} />
                  ) : (
                    <ThemedFolder size={22} uniProps={mutedColor} />
                  )}
                  <Text style={styles.heroTitle} numberOfLines={1}>
                    {title}
                  </Text>
                </View>
                <Text style={styles.heroSub} testID="project-home-subtitle">
                  {project?.isolated
                    ? "獨立專項：此專項內的對話記憶、檔案與搜尋僅限本專項內部，不會與主工作區或其他專項互通。"
                    : "此專案內的所有對話會自動共享 AI 記憶、專案指示與檔案，亦可跨對話搜尋過往討論。"}
                </Text>
              </View>

              {/* Real embedded YYC Composer (identical to normal chat: attachments, model picker, drag-drop) */}
              {projectId ? (
                <WorkspaceComposerEditingSessionsProvider
                  workspaceKey={`project-home-${projectId}`}
                  tabIds={sessionTabIds}
                >
                  <ComposerEditingScope tabId={draftKey} targetKey={draftKey}>
                    <NewWorkspaceScreen
                      key={`project-composer-${projectId}-${composerDraftId}`}
                      serverId=""
                      aviaryProjectId={projectId}
                      draftId={composerDraftId}
                      embeddedInProjectHome
                    />
                  </ComposerEditingScope>
                </WorkspaceComposerEditingSessionsProvider>
              ) : null}

              {/* Context grid: Memory/Instructions + Shared Files (resumable tus upload queue) */}
              <View style={compact ? styles.gridCompact : styles.gridWide}>
                <View
                  style={[styles.card, !compact && styles.gridCard]}
                  testID="project-home-memory-card"
                >
                  <View style={styles.cardTop}>
                    <View style={styles.tabs}>
                      <Pressable
                        testID="project-home-tab-memory"
                        accessibilityRole="button"
                        onPress={() => {
                          setTab("MEMORY.md");
                          setEditingDoc(false);
                        }}
                        style={[styles.tabBtn, tab === "MEMORY.md" && styles.tabBtnActive]}
                      >
                        <Text
                          style={[
                            styles.tabText,
                            tab === "MEMORY.md" && styles.tabTextActive,
                          ]}
                        >
                          AI 記憶
                        </Text>
                      </Pressable>
                      <Pressable
                        testID="project-home-tab-agents"
                        accessibilityRole="button"
                        onPress={() => {
                          setTab("AGENTS.md");
                          setEditingDoc(false);
                        }}
                        style={[styles.tabBtn, tab === "AGENTS.md" && styles.tabBtnActive]}
                      >
                        <Text
                          style={[
                            styles.tabText,
                            tab === "AGENTS.md" && styles.tabTextActive,
                          ]}
                        >
                          專案指示
                        </Text>
                      </Pressable>
                    </View>

                    {editingDoc ? (
                      <View style={styles.actionRow}>
                        <Pressable
                          testID="project-home-cancel-doc"
                          accessibilityRole="button"
                          accessibilityLabel="取消編輯"
                          onPress={() => setEditingDoc(false)}
                          disabled={savingDoc}
                          style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
                        >
                          <ThemedX size={15} uniProps={mutedColor} />
                        </Pressable>
                        <Pressable
                          testID="project-home-save-doc"
                          accessibilityRole="button"
                          accessibilityLabel="儲存"
                          onPress={() => void handleSaveDoc()}
                          disabled={savingDoc}
                          style={({ pressed }) => [styles.saveBtn, pressed && styles.pressed]}
                        >
                          <ThemedCheck size={14} uniProps={fgColor} />
                          <Text style={styles.saveBtnText}>
                            {savingDoc ? "儲存中…" : "儲存"}
                          </Text>
                        </Pressable>
                      </View>
                    ) : (
                      <Pressable
                        testID="project-home-edit-doc"
                        accessibilityRole="button"
                        onPress={() => {
                          setDocDraft(activeDocText);
                          setEditingDoc(true);
                        }}
                        style={({ hovered, pressed }) => [
                          styles.outlineBtn,
                          hovered && styles.btnHovered,
                          pressed && styles.pressed,
                        ]}
                      >
                        <ThemedPencil size={13} uniProps={mutedColor} />
                        <Text style={styles.outlineBtnText}>編輯</Text>
                      </Pressable>
                    )}
                  </View>

                  {editingDoc ? (
                    <TextInput
                      testID="project-home-doc-input"
                      multiline
                      value={docDraft}
                      onChangeText={setDocDraft}
                      placeholder={
                        tab === "MEMORY.md"
                          ? "記下此專案的重要背景、偏好與決定…"
                          : "寫下此專案每次對話都要遵守的指示…"
                      }
                      placeholderTextColor="#888"
                      style={styles.docEditor}
                      textAlignVertical="top"
                    />
                  ) : loadingFiles && !activeDocText ? (
                    <Text style={styles.emptyText}>載入中…</Text>
                  ) : activeDocText.trim().length > 0 ? (
                    <View testID="project-home-doc-body">
                      <MarkdownRenderer text={activeDocText} selectable />
                    </View>
                  ) : (
                    <Text style={styles.emptyText}>
                      {tab === "MEMORY.md"
                        ? "未有專案記憶。喺呢個專案同 AI 對話時，只需講「記住呢件事」，AI 就會自動幫你更新並喺往後所有新對話自動記住。"
                        : "未有專案指示。按「編輯」寫低固定規則、語氣或者輸出格式，每次新對話都會自動套用。"}
                    </Text>
                  )}
                </View>

                <View
                  style={[styles.card, !compact && styles.gridCard]}
                  testID="project-home-files-card"
                >
                  <View style={styles.cardTop}>
                    <Text style={styles.cardTitle}>專案檔案（{visibleFiles.length}）</Text>
                    {Platform.OS === "web" ? (
                      <>
                        <input
                          ref={fileInputRef}
                          type="file"
                          multiple
                          style={{ display: "none" }}
                          onChange={handleWebFileChange}
                        />
                        <Pressable
                          testID="project-home-upload-btn"
                          accessibilityRole="button"
                          onPress={() => fileInputRef.current?.click()}
                          style={({ hovered, pressed }) => [
                            styles.outlineBtn,
                            hovered && styles.btnHovered,
                            pressed && styles.pressed,
                          ]}
                        >
                          <ThemedUpload size={13} uniProps={mutedColor} />
                          <Text style={styles.outlineBtnText}>上載檔案</Text>
                        </Pressable>
                      </>
                    ) : null}
                  </View>

                  {isOffline && activeUploads.length > 0 ? (
                    <View style={styles.offlineBanner} testID="project-home-offline-banner">
                      <Text style={styles.offlineBannerText}>
                        網路已中斷：上載已安全暫停於伺服器，恢復連線後將自動續傳。
                      </Text>
                    </View>
                  ) : null}

                  {/* Active resumable upload queue (tus 5 MiB chunks, pause/resume/cancel) */}
                  {activeUploads.length > 0 ? (
                    <View style={styles.list} testID="project-home-upload-queue">
                      {activeUploads.map((item) => {
                        const pct =
                          item.totalBytes > 0
                            ? Math.min(100, Math.round((item.uploadedBytes / item.totalBytes) * 100))
                            : 0;
                        const canResume = item.status === "paused" || item.status === "error";
                        return (
                          <View
                            key={item.id}
                            style={styles.uploadRow}
                            testID={`project-upload-row-${item.fileName}`}
                          >
                            <View style={styles.uploadTop}>
                              <View style={styles.fileInfo}>
                                <Text style={styles.fileName} numberOfLines={1}>
                                  {item.fileName}
                                </Text>
                                <Text style={styles.fileMeta}>{uploadStatusLabel(item)}</Text>
                              </View>
                              <View style={styles.actionRow}>
                                <Pressable
                                  testID={`project-upload-toggle-${item.fileName}`}
                                  accessibilityRole="button"
                                  accessibilityLabel={canResume ? "繼續上載" : "暫停上載"}
                                  onPress={() => {
                                    if (canResume) uploadManagerRef.current?.resume(item.id);
                                    else void uploadManagerRef.current?.pause(item.id);
                                  }}
                                  style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
                                >
                                  {canResume ? (
                                    <ThemedPlay size={14} uniProps={fgColor} />
                                  ) : (
                                    <ThemedPause size={14} uniProps={mutedColor} />
                                  )}
                                </Pressable>
                                <Pressable
                                  testID={`project-upload-cancel-${item.fileName}`}
                                  accessibilityRole="button"
                                  accessibilityLabel="取消上載"
                                  onPress={() => void uploadManagerRef.current?.cancel(item.id)}
                                  style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
                                >
                                  <ThemedX size={14} uniProps={dangerColor} />
                                </Pressable>
                              </View>
                            </View>
                            <View style={styles.progressTrack}>
                              <View
                                style={[
                                  styles.progressFill,
                                  { width: `${pct}%` },
                                  item.status === "retrying" && styles.progressRetrying,
                                  (item.status === "paused" || item.status === "waiting_network") &&
                                    styles.progressPaused,
                                ]}
                              />
                            </View>
                          </View>
                        );
                      })}
                    </View>
                  ) : null}

                  {visibleFiles.length === 0 && activeUploads.length === 0 ? (
                    <Text style={styles.emptyText}>
                      未有共用檔案。上載 PDF、Excel、影片或大型參考資料（自動支援分片斷點續傳），專案入面每個對話嘅 AI 都可以直接讀取。
                    </Text>
                  ) : visibleFiles.length > 0 ? (
                    <View style={styles.list}>
                      {visibleFiles.map((entry) => (
                        <View key={entry.name} style={styles.fileRow}>
                          <ThemedFileText size={16} uniProps={mutedColor} />
                          <View style={styles.fileInfo}>
                            <Text style={styles.fileName} numberOfLines={1}>
                              {entry.name}
                            </Text>
                            {entry.size != null ? (
                              <Text style={styles.fileMeta}>{formatBytes(entry.size)}</Text>
                            ) : null}
                          </View>
                          {entry.type === "file" ? (
                            <Pressable
                              testID={`project-home-download-${entry.name}`}
                              accessibilityRole="button"
                              accessibilityLabel={`下載 ${entry.name}`}
                              onPress={() => {
                                const url = projectFileRawUrl(projectId, entry.name, false);
                                void openServerFile(url, entry.name).catch(() => undefined);
                              }}
                              style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
                            >
                              <ThemedDownload size={15} uniProps={mutedColor} />
                            </Pressable>
                          ) : null}
                          {entry.type === "file" ? (
                            <Pressable
                              testID={`project-home-delete-${entry.name}`}
                              accessibilityRole="button"
                              accessibilityLabel={`刪除 ${entry.name}`}
                              onPress={() => void handleDeleteFile(entry.name)}
                              style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
                            >
                              <ThemedTrash2 size={15} uniProps={mutedColor} />
                            </Pressable>
                          ) : null}
                        </View>
                      ))}
                    </View>
                  ) : null}
                </View>
              </View>

              {/* Project conversations */}
              <View style={styles.card} testID="project-home-chats-card">
                <Text style={styles.cardTitle}>專案對話（{projectChats.length}）</Text>
                {projectChats.length === 0 ? (
                  <Text style={styles.emptyText}>
                    呢個專案暫時未有對話。喺上面輸入訊息就可以開始第一個對話。
                  </Text>
                ) : (
                  <View style={styles.list}>
                    {projectChats.map((chat) => (
                      <Pressable
                        key={`${chat.serverId}:${chat.workspaceId}`}
                        testID={`project-home-chat-${chat.workspaceId}`}
                        accessibilityRole="button"
                        onPress={() =>
                          openWorkspaceFromList({
                            serverId: chat.serverId,
                            workspaceId: chat.workspaceId,
                          })
                        }
                        style={({ hovered, pressed }) => [
                          styles.chatRow,
                          hovered && styles.btnHovered,
                          pressed && styles.pressed,
                        ]}
                      >
                        <ThemedMessageSquare size={15} uniProps={mutedColor} />
                        <Text style={styles.chatTitle} numberOfLines={1}>
                          {chat.title}
                        </Text>
                      </Pressable>
                    ))}
                  </View>
                )}
              </View>
            </View>
          </ScrollView>
        )}
      </FloatingHeaderLayout>

      {project ? (
        <ProjectShareSheet
          visible={shareOpen}
          projectId={project.id}
          projectName={project.name}
          onClose={() => setShareOpen(false)}
        />
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  screen: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
  },
  scroll: {
    flex: 1,
  },
  content: {
    paddingHorizontal: theme.spacing[4],
    paddingBottom: theme.spacing[8],
    alignItems: "center",
  },
  container: {
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    gap: theme.spacing[6],
  },
  headerLeft: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    flex: 1,
    minWidth: 0,
  },
  headerTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
    flexShrink: 1,
  },
  headerActions: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
  },
  heroBlock: {
    gap: theme.spacing[1],
  },
  heroTitleRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  heroTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize["2xl"],
    fontWeight: theme.fontWeight.semibold,
    flexShrink: 1,
  },
  heroSub: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: SIDEBAR_ROW_LINE_HEIGHT,
  },
  renameRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    flex: 1,
  },
  renameInput: {
    flex: 1,
    maxWidth: 320,
    minHeight: density.rowHeight,
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  errorBanner: {
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.statusDanger,
    backgroundColor: theme.colors.surface1,
  },
  errorText: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.base,
  },
  offlineBanner: {
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.statusDanger,
    backgroundColor: theme.colors.surface0,
  },
  offlineBannerText: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.sm,
    lineHeight: 18,
  },
  gridCompact: {
    flexDirection: "column",
    gap: theme.spacing[4],
    alignItems: "stretch",
  },
  gridWide: {
    flexDirection: "row",
    gap: theme.spacing[4],
    alignItems: "stretch",
  },
  gridCard: {
    flex: 1,
    minWidth: 0,
  },
  card: {
    borderRadius: theme.borderRadius.xl,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    padding: theme.spacing[4],
    gap: theme.spacing[3],
  },
  cardTop: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
    flexWrap: "wrap",
  },
  cardTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
  },
  tabs: {
    flexDirection: "row",
    gap: 4,
    padding: 3,
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface2,
  },
  tabBtn: {
    minHeight: { xs: 44, md: 30 },
    paddingHorizontal: theme.spacing[3],
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  tabBtnActive: {
    backgroundColor: theme.colors.surface0,
  },
  tabText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  tabTextActive: {
    color: theme.colors.foreground,
    fontWeight: theme.fontWeight.semibold,
  },
  actionRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
  },
  outlineBtn: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1.5],
    minHeight: { xs: 44, md: 32 },
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
  },
  outlineBtnText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  saveBtn: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    minHeight: { xs: 44, md: 32 },
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface3,
  },
  saveBtnText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
  },
  iconBtn: {
    width: density.iconButton,
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  btnHovered: {
    backgroundColor: theme.colors.surfaceSidebarHover,
  },
  pressed: {
    opacity: 0.72,
  },
  docEditor: {
    minHeight: 180,
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.content,
    lineHeight: 22,
  },
  emptyText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: 21,
  },
  list: {
    gap: theme.spacing[2],
  },
  uploadRow: {
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    gap: theme.spacing[2],
  },
  uploadTop: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  progressTrack: {
    height: 6,
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface2,
    overflow: "hidden",
  },
  progressFill: {
    height: "100%",
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.foreground,
  },
  progressRetrying: {
    backgroundColor: theme.colors.statusWarning,
  },
  progressPaused: {
    backgroundColor: theme.colors.foregroundMuted,
  },
  fileRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    minHeight: density.rowHeight,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1.5],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
  },
  fileInfo: {
    flex: 1,
    minWidth: 0,
  },
  fileName: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  fileMeta: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  chatRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    minHeight: density.rowHeight,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface0,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  chatTitle: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    lineHeight: SIDEBAR_ROW_LINE_HEIGHT,
  },
}));
