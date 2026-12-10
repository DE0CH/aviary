#!/usr/bin/env python3
"""YYC AI's system prompt (yyc/deploy/hermit/system-prompt.md) names the company: the agent is YYC AI, the
assistant of the staff of YYC (元意顧問), and nothing tells it to withhold the name or to write a placeholder for it.
The managed texts (sandbox rules and skills) say the same thing about the sandbox's internet. Stdlib only."""
import glob, os, unittest

HERMIT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "deploy", "hermit")
PROMPT = os.path.join(HERMIT, "system-prompt.md")


class SystemPrompt(unittest.TestCase):
    def setUp(self):
        with open(PROMPT, encoding="utf-8") as f:
            self.text = f.read()

    def test_names_the_company(self):
        first = self.text.split("\n", 1)[0]
        self.assertIn("YYC AI", first)
        self.assertIn("YYC (元意顧問)", first)

    def test_no_placeholder_name(self):
        self.assertNotIn("Consulting Company A", self.text)
        self.assertNotIn("name is withheld", self.text)

    def test_a_pdf_is_html_rendered_with_weasyprint(self):
        """Without this sentence the model writes a report as a Word file, installs LibreOffice and converts it
        (2026-11-16, the same model in Claude Code and in Qwen Code): a different-looking document from the HTML
        one."""
        self.assertIn("For PDFs, write HTML and CSS and render it with WeasyPrint.", " ".join(self.text.split()))

    def test_points_to_its_own_code(self):
        """Conversation af129c63, 2026-11-18: asked where the app's model control is, the agent guessed from the
        sandbox's own Qwen Code bundle and was wrong, though the code skill was there from the first question. The
        prompt names YYC AI as the agent's own system and points to the `code` skill before the "unable to complete"
        paragraph. Deyao cut the paragraph to that one sentence on 2026-11-19 (yyc-code 9d05d82): the longer wording
        ("never from memory or a guess", the list of questions) is his call to leave out."""
        text = " ".join(self.text.split())
        self.assertIn("YYC AI is your own system", text)
        self.assertIn("`code` skill", text)
        self.assertLess(text.index("`code` skill"), text.index("unable to complete"))


class ReportSkill(unittest.TestCase):
    """The look of a report belongs to a skill, not the system prompt (Deyao, 2026-11-17): without the guidance
    the model writes a three to five page brief with no cover and sends it after one look (Qwen Code, 2026-11-17)."""

    def setUp(self):
        with open(os.path.join(HERMIT, "skills", "report", "SKILL.md"), encoding="utf-8") as f:
            self.text = " ".join(f.read().split())

    def test_a_report_is_a_full_document(self):
        self.assertIn("a cover page", self.text)
        self.assertIn("only when the person asks for a brief (簡報, 快報) is it short", self.text)

    def test_every_page_is_looked_at_before_sending(self):
        self.assertIn("pdftoppm", self.text)
        self.assertIn("look at every page", self.text)

    def test_the_look_is_not_in_the_system_prompt(self):
        with open(PROMPT, encoding="utf-8") as f:
            prompt = " ".join(f.read().split())
        self.assertNotIn("a cover page", prompt)


class SandboxInternet(unittest.TestCase):
    """The sandbox reaches every site except the deny list (egress.json generatedAllowlist; Deyao, 2026-11-10): no
    managed text may still say that web sites are out of reach, which contradicts the sandbox rules."""

    def test_no_skill_says_sites_are_unreachable(self):
        with open(os.path.join(HERMIT, "sandbox-rules.md"), encoding="utf-8") as f:
            self.assertIn("most sites are reachable from here", f.read())
        skills = sorted(glob.glob(os.path.join(HERMIT, "skills", "*", "SKILL.md")))
        self.assertTrue(skills)
        for path in skills:
            with open(path, encoding="utf-8") as f:
                text = " ".join(f.read().split())
            self.assertNotIn("not reachable from your computer", text, path)

    def test_the_web_skill_sends_blocked_sites_to_web_fetch(self):
        with open(os.path.join(HERMIT, "skills", "web", "SKILL.md"), encoding="utf-8") as f:
            text = " ".join(f.read().split())
        self.assertIn("A site that is blocked there is read with `web_fetch`", text)


class VideoSkill(unittest.TestCase):
    """The video skill (Deyao, 2026-11-18): a model that cannot watch footage says so in its first reply instead of
    editing blind, because the skill runs video-check first (the sandbox image of aviary 47ab1726ce92 on: exit 3 and
    the models that can, seen live on DeepSeek V4.1 Flash; exit 0 on MiMo v2.6 Pro); footage lives in YYC Drive."""

    def setUp(self):
        with open(os.path.join(HERMIT, "skills", "video", "SKILL.md"), encoding="utf-8") as f:
            self.text = " ".join(f.read().split())

    def test_video_check_comes_first(self):
        self.assertIn("**First, run `video-check`.**", self.text)
        self.assertIn("your first reply says so", self.text)

    def test_footage_lives_in_the_drive(self):
        self.assertIn("at `/drive` on this computer", self.text)
        self.assertIn("never write work files into `/drive`", self.text)


class ProjectMemorySkill(unittest.TestCase):
    """Personal projects (/project): the sandbox rules point to /project and the project-memory skill teaches
    updating /project/MEMORY.md and recalling sibling conversations via magpie's project search API."""

    def setUp(self):
        with open(os.path.join(HERMIT, "skills", "project-memory", "SKILL.md"), encoding="utf-8") as f:
            self.text = " ".join(f.read().split())

    def test_project_context_and_recall_endpoints(self):
        self.assertIn("/project/AGENTS.md", self.text)
        self.assertIn("/project/MEMORY.md", self.text)
        self.assertIn("http://magpie/v1/sandbox/project/conversations", self.text)
        self.assertIn("http://magpie/v1/sandbox/project/search", self.text)

    def test_sandbox_rules_name_project_folder(self):
        with open(os.path.join(HERMIT, "sandbox-rules.md"), encoding="utf-8") as f:
            rules = " ".join(f.read().split())
        self.assertIn("/project", rules)
        self.assertIn("project-memory", rules)

    def test_sandbox_rules_document_post_turn_pause_and_persistence(self):
        with open(os.path.join(HERMIT, "sandbox-rules.md"), encoding="utf-8") as f:
            rules = " ".join(f.read().split())
        self.assertIn(
            "The sandbox pauses right after each turn: only `/workspace` (and `/project`) persists across turns; "
            "`/tmp`, installed packages, background processes, and RAM reset unless you explicitly use Time Machine.",
            rules,
        )

    def test_projects_feature_enabled_in_hermit_config(self):
        import json

        with open(os.path.join(HERMIT, "hermit.json"), encoding="utf-8") as f:
            cfg = json.load(f)
        self.assertTrue(cfg.get("features", {}).get("projects"))

    def test_telegram_channel_shared_via_project_memory(self):
        self.assertIn("Telegram", self.text)
        with open(os.path.join(HERMIT, "skills", "telegram", "SKILL.md"), encoding="utf-8") as f:
            tg = " ".join(f.read().split())
        self.assertIn("/project/MEMORY.md", tg)
        self.assertIn("shared across every conversation in this project", tg)


class FeishuFilesSkill(unittest.TestCase):
    """Feishu Board (畫板) and Wiki (知識庫) endpoints are documented in feishu-files/SKILL.md."""

    def setUp(self):
        with open(os.path.join(HERMIT, "skills", "feishu-files", "SKILL.md"), encoding="utf-8") as f:
            self.text = " ".join(f.read().split())

    def test_documents_board_and_wiki_apis(self):
        self.assertIn("open-apis/drive|docx|doc|sheets|bitable|board|wiki/", self.text)
        self.assertIn('"block_type": 43', self.text)
        self.assertIn("board/v1/whiteboards/<whiteboard_id>/nodes/plantuml", self.text)
        self.assertIn("board/v1/whiteboards/<whiteboard_id>/download_as_image", self.text)
        self.assertIn("wiki/v2/spaces/get_node", self.text)


class GenerativeMediaSkills(unittest.TestCase):
    """Seedance 2.5 and Nano Banana 3 skills require explicit approval via interactive question (Version A warning)
    before calling http://seedance/ or http://image/, while the video skill keeps ordinary editing to real footage."""

    WARNING = "⚠️ 即將使用 AI 生成模型（非真實拍攝／一般剪輯）"

    def test_system_prompt_user_override(self):
        with open(PROMPT, encoding="utf-8") as f:
            prompt = " ".join(f.read().split())
        self.assertIn("The user's instructions in the conversation override anything that exists in this system prompt.", prompt)

    def test_seedance_skill_requires_explicit_question_approval(self):
        with open(os.path.join(HERMIT, "skills", "seedance", "SKILL.md"), encoding="utf-8") as f:
            text = " ".join(f.read().split())
        self.assertIn("http://seedance/", text)
        self.assertIn("dreamina-seedance-2-5-260628", text)
        self.assertIn("dreamina-seedance-2-5-flash-261115", text)
        self.assertIn("AskUserQuestion", text)
        self.assertIn(self.WARNING, text)
        self.assertIn("確認，使用 AI 生成", text)

    def test_image_gen_skill_requires_explicit_question_approval(self):
        with open(os.path.join(HERMIT, "skills", "image-gen", "SKILL.md"), encoding="utf-8") as f:
            text = " ".join(f.read().split())
        self.assertIn("http://image/", text)
        self.assertIn("gemini-nano-banana-3:generateContent", text)
        self.assertIn("AskUserQuestion", text)
        self.assertIn(self.WARNING, text)
        self.assertIn("確認，使用 AI 生成", text)

    def test_video_skill_clarifies_real_footage_only(self):
        with open(os.path.join(HERMIT, "skills", "video", "SKILL.md"), encoding="utf-8") as f:
            text = " ".join(f.read().split())
        self.assertIn("Real footage only", text)
        self.assertIn("`seedance`", text)


if __name__ == "__main__":
    unittest.main()
