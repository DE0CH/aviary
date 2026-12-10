package expo.modules.chatscrollview

import android.view.View
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition

class ChatScrollViewModule : Module() {
  override fun definition() = ModuleDefinition {
    Name("ChatScrollView")

    View(ChatScrollView::class) {
      GroupView<ChatScrollView> {
        AddChildView<View> { parent, child, index ->
          parent.addContentChild(child, index)
        }
        GetChildCount { parent ->
          parent.getContentChildCount()
        }
        GetChildViewAt<View> { parent, index ->
          parent.getContentChildAt(index)
        }
        RemoveChildViewAt { parent, index ->
          parent.removeContentChildAt(index)
        }
        RemoveChildView<View> { parent, child ->
          parent.removeContentChild(child)
        }
      }

      Events(
        "onChatScroll",
        "onChatScrollBeginDrag",
        "onChatScrollEndDrag",
        "onChatMomentumScrollBegin",
        "onChatMomentumScrollEnd",
        "onPinnedToBottomChange",
        "onChatContentSizeChange"
      )

      Prop("sessionKey") { view: ChatScrollView, value: String ->
        view.setSessionKey(value)
      }

      Prop("followEpoch") { view: ChatScrollView, value: Int ->
        view.setFollowEpoch(value)
      }

      Prop("followAnimated") { view: ChatScrollView, value: Boolean ->
        view.setFollowAnimated(value)
      }

      Prop("detachEpoch") { view: ChatScrollView, value: Int ->
        view.setDetachEpoch(value)
      }

      Prop("topInset") { view: ChatScrollView, value: Double ->
        view.setTopInset(value)
      }

      Prop("bottomInset") { view: ChatScrollView, value: Double ->
        view.setBottomInset(value)
      }

      Prop("nearBottomThreshold") { view: ChatScrollView, value: Double ->
        view.setNearBottomThreshold(value)
      }

      Prop("scrollEnabled") { view: ChatScrollView, value: Boolean ->
        view.setScrollEnabled(value)
      }

      Prop("showsVerticalScrollIndicator") { view: ChatScrollView, value: Boolean ->
        view.setShowsVerticalScrollIndicator(value)
      }

      Prop("contentHeightHint") { view: ChatScrollView, value: Double ->
        view.setContentHeightHint(value)
      }

      Prop("jitterProbeTargetId") { view: ChatScrollView, value: String? ->
        view.setJitterProbeTargetId(value)
      }

      OnViewDidUpdateProps { view: ChatScrollView ->
        view.onDidUpdateProps()
      }

      OnViewDestroys { view: ChatScrollView ->
        view.cleanup()
      }

      AsyncFunction("scrollToBottom") { view: ChatScrollView, animated: Boolean ->
        view.scrollToBottom(animated)
      }

      AsyncFunction("stopFollowing") { view: ChatScrollView ->
        view.stopFollowing()
      }

      AsyncFunction("scrollToOffset") { view: ChatScrollView, y: Double, animated: Boolean ->
        view.scrollToOffset(y, animated)
      }

      AsyncFunction("startJitterProbe") { view: ChatScrollView, targetTestId: String ->
        view.startJitterProbe(targetTestId)
      }

      AsyncFunction("stopJitterProbe") { view: ChatScrollView ->
        view.stopJitterProbe()
      }
    }
  }
}
