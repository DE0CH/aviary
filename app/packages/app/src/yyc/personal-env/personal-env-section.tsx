import { useCallback, useEffect, useState } from "react";
import { Pressable, Text, TextInput, View } from "react-native";
import { StyleSheet, useUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { SettingsCard, SettingsSection } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { viewAsReadOnly } from "@/yyc/view-as";
import {
  getUserEnv,
  isValidSkillName,
  listUserEnvRevisions,
  revertUserEnv,
  saveUserEnv,
  type UserEnvRevision,
} from "./personal-env-api";

export function PersonalEnvSection() {
  const { t } = useTranslation();
  const { theme } = useUnistyles();
  const readOnly = viewAsReadOnly();

  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [claudeMd, setClaudeMd] = useState("");
  const [skills, setSkills] = useState<Record<string, string>>({});
  const [revision, setRevision] = useState(0);
  const [newSkillName, setNewSkillName] = useState("");
  const [selectedSkill, setSelectedSkill] = useState<string | null>(null);
  const [revisions, setRevisions] = useState<UserEnvRevision[]>([]);
  const [showHistory, setShowHistory] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const env = await getUserEnv();
      setClaudeMd(env.claudeMd ?? "");
      setSkills(env.skills ?? {});
      setRevision(env.revision ?? 0);
    } catch (e) {
      setError(e instanceof Error ? e.message : t("settings.personalEnv.loadError"));
    } finally {
      setLoading(false);
    }
  }, [t]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleSave = useCallback(async () => {
    if (readOnly || saving) return;
    setSaving(true);
    setError(null);
    setStatus(null);
    try {
      const saved = await saveUserEnv(claudeMd, skills);
      setRevision(saved.revision);
      setStatus(t("settings.personalEnv.saved", { revision: saved.revision }));
      if (showHistory) {
        const list = await listUserEnvRevisions(20);
        setRevisions(list);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : t("settings.personalEnv.saveError"));
    } finally {
      setSaving(false);
    }
  }, [claudeMd, readOnly, saving, showHistory, skills, t]);

  const handleAddSkill = useCallback(() => {
    const trimmed = newSkillName.trim();
    if (!isValidSkillName(trimmed)) {
      setError(t("settings.personalEnv.invalidSkillName"));
      return;
    }
    setError(null);
    setSkills((prev) => ({ ...prev, [trimmed]: prev[trimmed] ?? `# ${trimmed}\n` }));
    setSelectedSkill(trimmed);
    setNewSkillName("");
  }, [newSkillName, t]);

  const handleDeleteSkill = useCallback((name: string) => {
    setSkills((prev) => {
      const next = { ...prev };
      delete next[name];
      return next;
    });
    setSelectedSkill((cur) => (cur === name ? null : cur));
  }, []);

  const handleToggleHistory = useCallback(async () => {
    const next = !showHistory;
    setShowHistory(next);
    if (next) {
      try {
        const list = await listUserEnvRevisions(20);
        setRevisions(list);
      } catch (e) {
        setError(e instanceof Error ? e.message : t("settings.personalEnv.loadError"));
      }
    }
  }, [showHistory, t]);

  const handleRevert = useCallback(
    async (targetRev: number) => {
      if (readOnly || saving) return;
      setSaving(true);
      setError(null);
      setStatus(null);
      try {
        const env = await revertUserEnv(targetRev);
        setClaudeMd(env.claudeMd);
        setSkills(env.skills);
        setRevision(env.revision);
        setStatus(t("settings.personalEnv.reverted", { from: targetRev, revision: env.revision }));
        const list = await listUserEnvRevisions(20);
        setRevisions(list);
      } catch (e) {
        setError(e instanceof Error ? e.message : t("settings.personalEnv.saveError"));
      } finally {
        setSaving(false);
      }
    },
    [readOnly, saving, t],
  );

  const skillNames = Object.keys(skills).sort();

  return (
    <SettingsSection title={t("settings.personalEnv.title")}>
      <SettingsCard>
        <View style={styles.container} testID="personal-env-section">
          <Text style={styles.hint}>{t("settings.personalEnv.description")}</Text>

          <Text style={styles.label}>{t("settings.personalEnv.instructionsLabel")}</Text>
          <TextInput
            testID="personal-env-claude-md"
            style={[styles.textarea, { color: theme.colors.foreground }]}
            multiline
            editable={!readOnly && !loading}
            value={claudeMd}
            onChangeText={setClaudeMd}
            placeholder={t("settings.personalEnv.instructionsPlaceholder")}
            placeholderTextColor={theme.colors.foregroundMuted}
            textAlignVertical="top"
          />

          <Text style={styles.label}>{t("settings.personalEnv.skillsLabel")}</Text>
          {!readOnly ? (
            <View style={styles.addRow}>
              <TextInput
                testID="personal-env-new-skill-name"
                style={[styles.input, { color: theme.colors.foreground }]}
                value={newSkillName}
                onChangeText={setNewSkillName}
                placeholder={t("settings.personalEnv.skillNamePlaceholder")}
                placeholderTextColor={theme.colors.foregroundMuted}
                autoCapitalize="none"
                autoCorrect={false}
              />
              <Button variant="secondary" size="sm" onPress={handleAddSkill}>
                {t("settings.personalEnv.addSkill")}
              </Button>
            </View>
          ) : null}

          {skillNames.length > 0 ? (
            <View style={styles.skillList}>
              {skillNames.map((name) => {
                const active = selectedSkill === name;
                return (
                  <View key={name} style={styles.skillChipRow}>
                    <Pressable
                      onPress={() => setSelectedSkill(active ? null : name)}
                      style={[styles.skillChip, active && styles.skillChipActive]}
                    >
                      <Text style={styles.skillChipText}>{name}</Text>
                    </Pressable>
                    {!readOnly ? (
                      <Pressable onPress={() => handleDeleteSkill(name)} style={styles.deleteBtn}>
                        <Text style={styles.deleteBtnText}>{t("settings.personalEnv.removeSkill")}</Text>
                      </Pressable>
                    ) : null}
                  </View>
                );
              })}
            </View>
          ) : null}

          {selectedSkill && selectedSkill in skills ? (
            <View style={styles.skillEditor}>
              <Text style={styles.label}>{selectedSkill}/SKILL.md</Text>
              <TextInput
                style={[styles.textarea, { color: theme.colors.foreground }]}
                multiline
                editable={!readOnly}
                value={skills[selectedSkill] ?? ""}
                onChangeText={(body) => setSkills((prev) => ({ ...prev, [selectedSkill]: body }))}
                textAlignVertical="top"
              />
            </View>
          ) : null}

          <View style={styles.actions}>
            {!readOnly ? (
              <Button size="sm" onPress={handleSave} disabled={saving || loading}>
                {saving ? t("settings.personalEnv.saving") : t("settings.personalEnv.save")}
              </Button>
            ) : null}
            <Button variant="ghost" size="sm" onPress={handleToggleHistory} disabled={loading}>
              {showHistory
                ? t("settings.personalEnv.hideHistory")
                : t("settings.personalEnv.showHistory", { revision })}
            </Button>
          </View>

          {status ? <Text style={styles.status}>{status}</Text> : null}
          {error ? <Text style={styles.error}>{error}</Text> : null}

          {showHistory ? (
            <View style={styles.historyList}>
              {revisions.length === 0 ? (
                <Text style={styles.hint}>{t("settings.personalEnv.noRevisions")}</Text>
              ) : (
                revisions.map((r) => (
                  <View key={r.revision} style={styles.historyRow}>
                    <View style={styles.historyMeta}>
                      <Text style={styles.historyTitle}>
                        v{r.revision} · {new Date(r.updatedAt).toLocaleString()}
                      </Text>
                      <Text style={styles.hint} numberOfLines={1}>
                        {r.claudeMd.trim() || t("settings.personalEnv.emptyInstructions")}
                      </Text>
                    </View>
                    {!readOnly && r.revision !== revision ? (
                      <Button variant="secondary" size="sm" onPress={() => handleRevert(r.revision)} disabled={saving}>
                        {t("settings.personalEnv.revert")}
                      </Button>
                    ) : null}
                  </View>
                ))
              )}
            </View>
          ) : null}
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: {
    padding: theme.spacing[3],
    gap: theme.spacing[2],
  },
  hint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  label: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
    marginTop: theme.spacing[1],
  },
  textarea: {
    minHeight: 110,
    borderWidth: 1,
    borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.md,
    padding: theme.spacing[2],
    fontSize: theme.fontSize.sm,
  },
  addRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  input: {
    flex: 1,
    minHeight: 44,
    borderWidth: 1,
    borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.md,
    paddingHorizontal: theme.spacing[2],
    paddingVertical: theme.spacing[2],
    fontSize: theme.fontSize.sm,
  },
  skillList: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: theme.spacing[2],
  },
  skillChipRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 4,
  },
  skillChip: {
    minHeight: 44,
    justifyContent: "center",
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    borderRadius: theme.borderRadius.full,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  skillChipActive: {
    borderColor: theme.colors.primary,
  },
  skillChipText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  deleteBtn: {
    minHeight: 44,
    minWidth: 44,
    justifyContent: "center",
    alignItems: "center",
    paddingHorizontal: theme.spacing[2],
  },
  deleteBtnText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  skillEditor: {
    gap: theme.spacing[1],
  },
  actions: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    marginTop: theme.spacing[1],
  },
  status: {
    color: theme.colors.primary,
    fontSize: theme.fontSize.sm,
  },
  error: {
    color: "#dc2626",
    fontSize: theme.fontSize.sm,
  },
  historyList: {
    gap: theme.spacing[2],
    marginTop: theme.spacing[1],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
    paddingTop: theme.spacing[2],
  },
  historyRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
  },
  historyMeta: {
    flex: 1,
    gap: 2,
  },
  historyTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: "500",
  },
}));
