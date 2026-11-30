/**
 * Share modal for a personal project (`⋯ → 分享專案` or Project Home share button).
 * Creates frozen JuiceFS CoW snapshot links (`/p/<shareId>`) of `AGENTS.md`, `MEMORY.md`,
 * and `/project` files — never exposing private conversations.
 */
import React, { useCallback, useEffect, useMemo, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import { Button } from "@/components/ui/button";
import { useToast } from "@/contexts/toast-api-context";
import { copyText } from "@/plugins/react-native/clipboard";
import { absoluteUrl } from "@/yyc/api";
import {
  createProjectShare,
  listProjectShares,
  revokeProjectShare,
  type ProjectShareLink,
} from "./projects-api";

export function ProjectShareSheet({
  visible,
  projectId,
  projectName,
  onClose,
}: {
  visible: boolean;
  projectId: string;
  projectName: string;
  onClose: () => void;
}) {
  const toast = useToast();
  const [links, setLinks] = useState<ProjectShareLink[] | null>(null);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!projectId) return;
    try {
      setLinks(await listProjectShares(projectId));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }, [projectId]);

  useEffect(() => {
    if (!visible) return;
    setError(null);
    void load();
  }, [visible, load]);

  const handleCreateAndCopy = useCallback(async () => {
    setCreating(true);
    setError(null);
    try {
      const link = await createProjectShare(projectId);
      setLinks((cur) => [link, ...(cur ?? [])]);
      await copyText(absoluteUrl(link.url));
      toast.show("已複製專案分享連結");
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法建立分享連結");
    } finally {
      setCreating(false);
    }
  }, [projectId, toast]);

  const handleCopy = useCallback(
    async (link: ProjectShareLink) => {
      await copyText(absoluteUrl(link.url));
      toast.show("已複製專案分享連結");
    },
    [toast],
  );

  const handleRevoke = useCallback(async (link: ProjectShareLink) => {
    try {
      await revokeProjectShare(link.id);
      setLinks((cur) => (cur ?? []).filter((x) => x.id !== link.id));
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法撤銷連結");
    }
  }, []);

  const header = useMemo<SheetHeader>(
    () => ({ title: `分享專案「${projectName}」` }),
    [projectName],
  );

  return (
    <AdaptiveModalSheet
      visible={visible}
      onClose={onClose}
      header={header}
      testID="project-share-sheet"
    >
      <View style={styles.body}>
        <Text style={styles.description}>
          建立唯讀快照連結（包含專案指示、AI 記憶與共用檔案，不會分享你的私人對話）。同事開啟連結後可一鍵複製到自己的專案。
        </Text>
        <View style={styles.actions}>
          <Button
            variant="default"
            size="sm"
            style={styles.actionBtn}
            onPress={() => void handleCreateAndCopy()}
            disabled={creating}
            testID="project-share-copy-new"
          >
            {creating ? "建立中…" : "建立並複製連結"}
          </Button>
        </View>
        {error ? <Text style={styles.error}>{error}</Text> : null}
        {links && links.length > 0 ? (
          <View style={styles.links}>
            <Text style={styles.sectionTitle}>有效的分享連結</Text>
            {links.map((link) => (
              <View key={link.id} style={styles.linkRow} testID={`project-share-link-${link.id}`}>
                <Text style={styles.linkText} numberOfLines={1}>
                  {new Date(link.createdAt).toLocaleString()}
                </Text>
                <Button variant="ghost" size="sm" onPress={() => void handleCopy(link)}>
                  複製
                </Button>
                <Button variant="ghost" size="sm" onPress={() => void handleRevoke(link)}>
                  撤銷
                </Button>
              </View>
            ))}
          </View>
        ) : null}
      </View>
    </AdaptiveModalSheet>
  );
}

const styles = StyleSheet.create((theme) => ({
  body: {
    gap: theme.spacing[4],
    paddingBottom: theme.spacing[2],
  },
  description: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
  },
  actions: {
    flexDirection: "row",
    gap: theme.spacing[2],
  },
  actionBtn: {
    flex: 1,
  },
  error: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.base,
  },
  links: {
    gap: theme.spacing[1],
  },
  sectionTitle: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  linkRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  linkText: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
}));
