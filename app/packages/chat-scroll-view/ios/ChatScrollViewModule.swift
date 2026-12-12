import ExpoModulesCore
import UIKit

public final class ChatScrollViewModule: Module {
  public func definition() -> ModuleDefinition {
    FabricRecycleHiddenGuard.installOnce()
    Name("ChatScrollView")

    OnCreate {
      FabricRecycleHiddenGuard.installOnce()
    }

    View(ChatScrollView.self) {
      Events(
        "onChatScroll",
        "onChatScrollBeginDrag",
        "onChatScrollEndDrag",
        "onChatMomentumScrollBegin",
        "onChatMomentumScrollEnd",
        "onPinnedToBottomChange",
        "onChatContentSizeChange"
      )

      Prop("sessionKey") { (view: ChatScrollView, value: String) in
        view.setSessionKey(value)
      }

      Prop("followEpoch") { (view: ChatScrollView, value: Int) in
        view.setFollowEpoch(value)
      }

      Prop("followAnimated") { (view: ChatScrollView, value: Bool) in
        view.setFollowAnimated(value)
      }

      Prop("detachEpoch") { (view: ChatScrollView, value: Int) in
        view.setDetachEpoch(value)
      }

      Prop("topInset") { (view: ChatScrollView, value: Double) in
        view.setTopInset(CGFloat(value))
      }

      Prop("bottomInset") { (view: ChatScrollView, value: Double) in
        view.setBottomInset(CGFloat(value))
      }

      Prop("nearBottomThreshold") { (view: ChatScrollView, value: Double) in
        view.setNearBottomThreshold(CGFloat(value))
      }

      Prop("scrollEnabled") { (view: ChatScrollView, value: Bool) in
        view.setScrollEnabled(value)
      }

      Prop("showsVerticalScrollIndicator") { (view: ChatScrollView, value: Bool) in
        view.setShowsVerticalScrollIndicator(value)
      }

      Prop("contentHeightHint") { (view: ChatScrollView, value: Double) in
        view.setContentHeightHint(CGFloat(value))
      }

      Prop("jitterProbeTargetId") { (view: ChatScrollView, value: String?) in
        view.setJitterProbeTargetId(value)
      }

      OnViewDidUpdateProps { (view: ChatScrollView) in
        view.didUpdateProps()
      }

      AsyncFunction("scrollToBottom") { (view: ChatScrollView, animated: Bool) in
        MainActor.assumeIsolated {
          view.scrollToBottom(animated: animated)
        }
      }

      AsyncFunction("stopFollowing") { (view: ChatScrollView) in
        MainActor.assumeIsolated {
          view.stopFollowing()
        }
      }

      AsyncFunction("scrollToOffset") { (view: ChatScrollView, y: Double, animated: Bool) in
        MainActor.assumeIsolated {
          view.scrollToOffset(y: CGFloat(y), animated: animated)
        }
      }

      AsyncFunction("startJitterProbe") { (view: ChatScrollView, targetTestId: String) in
        MainActor.assumeIsolated {
          view.startJitterProbe(targetTestId: targetTestId)
        }
      }

      AsyncFunction("stopJitterProbe") { (view: ChatScrollView) -> [String: Any] in
        return MainActor.assumeIsolated {
          view.stopJitterProbe()
        }
      }
    }
  }
}
