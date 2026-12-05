// VoiceType fcitx5 addon.
//
// Exposes org.voicetype.Output1 at /org/voicetype/Output on fcitx5's own
// session-bus connection (bus name org.fcitx.Fcitx5). The VoiceType daemon
// calls it to show realtime transcripts as preedit and to commit final text
// into whichever input context currently has focus.
//
// It also swallows the main key of VoiceType's shortcuts (the T of
// Meta+Shift+T): the daemon sees keys through evdev, which can't stop them,
// so without this the focused app would type a "T" as well. The daemon sends
// the shortcut list with SetShortcuts; it is dropped when the daemon leaves
// the bus, so keys are never eaten while VoiceType isn't running.

#include <fcitx-utils/dbus/bus.h>
#include <fcitx-utils/dbus/message.h>
#include <fcitx-utils/dbus/objectvtable.h>
#include <fcitx-utils/dbus/servicewatcher.h>
#include <fcitx-utils/handlertable.h>
#include <fcitx-utils/key.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/textformatflags.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/text.h>
#include <fcitx/userinterface.h>
#include <fcitx-module/dbus/dbus_public.h>

#include <cstdint>
#include <memory>
#include <set>
#include <string>
#include <utility>
#include <vector>

namespace {

FCITX_DEFINE_LOG_CATEGORY(voicetype_log, "voicetype");
#define VT_DEBUG() FCITX_LOGC(voicetype_log, Debug)
#define VT_WARN() FCITX_LOGC(voicetype_log, Warn)

constexpr char kPath[] = "/org/voicetype/Output";
constexpr char kInterface[] = "org.voicetype.Output1";
constexpr char kDaemonName[] = "org.voicetype.Daemon";

// Modifier bits used by the daemon (crate::hotkeys).
constexpr uint32_t kCtrl = 1, kAlt = 2, kShift = 4, kMeta = 8;

using Shortcut = std::pair<uint32_t, uint32_t>; // (modifier bits, evdev code)
using ShortcutList = std::vector<fcitx::dbus::DBusStruct<uint32_t, uint32_t>>;

uint32_t modifierBits(fcitx::KeyStates states) {
    uint32_t mods = 0;
    if (states.test(fcitx::KeyState::Ctrl)) {
        mods |= kCtrl;
    }
    if (states.test(fcitx::KeyState::Alt)) {
        mods |= kAlt;
    }
    if (states.test(fcitx::KeyState::Shift)) {
        mods |= kShift;
    }
    if (states.test(fcitx::KeyState::Super) ||
        states.test(fcitx::KeyState::Super2)) {
        mods |= kMeta;
    }
    return mods;
}

class VoiceTypeAddon;

class OutputObject : public fcitx::dbus::ObjectVTable<OutputObject> {
public:
    explicit OutputObject(VoiceTypeAddon *addon) : addon_(addon) {}

    std::string ping();
    bool setPreedit(const std::string &text);
    bool clearPreedit();
    bool commit(const std::string &text);
    void setShortcuts(const ShortcutList &list);

private:
    VoiceTypeAddon *addon_;
    FCITX_OBJECT_VTABLE_METHOD(ping, "Ping", "", "s");
    FCITX_OBJECT_VTABLE_METHOD(setPreedit, "SetPreedit", "s", "b");
    FCITX_OBJECT_VTABLE_METHOD(clearPreedit, "ClearPreedit", "", "b");
    FCITX_OBJECT_VTABLE_METHOD(commit, "Commit", "s", "b");
    FCITX_OBJECT_VTABLE_METHOD(setShortcuts, "SetShortcuts", "a(uu)", "");
};

class VoiceTypeAddon : public fcitx::AddonInstance {
    // Declared first: dbus() is an `auto` function used by the constructor,
    // and instance_ must be initialized before it runs.
    fcitx::Instance *instance_;
    FCITX_ADDON_DEPENDENCY_LOADER(dbus, instance_->addonManager());

public:
    explicit VoiceTypeAddon(fcitx::Instance *instance)
        : instance_(instance), object_(std::make_unique<OutputObject>(this)) {
        auto *dbusAddon = dbus();
        if (!dbusAddon) {
            VT_WARN() << "dbus addon unavailable; VoiceType output disabled";
            return;
        }
        auto *bus = dbusAddon->call<fcitx::IDBusModule::bus>();
        if (!bus || !bus->addObjectVTable(kPath, kInterface, *object_)) {
            VT_WARN() << "failed to register " << kPath;
            return;
        }

        // Forget the shortcuts when the daemon quits or crashes.
        serviceWatcher_ = std::make_unique<fcitx::dbus::ServiceWatcher>(*bus);
        daemonWatch_ = serviceWatcher_->watchService(
            kDaemonName, [this](const std::string &, const std::string &,
                                const std::string &newOwner) {
                if (newOwner.empty()) {
                    shortcuts_.clear();
                    swallowed_.clear();
                }
            });

        keyWatch_ = instance_->watchEvent(
            fcitx::EventType::InputContextKeyEvent,
            fcitx::EventWatcherPhase::PreInputMethod,
            [this](fcitx::Event &event) {
                onKey(static_cast<fcitx::KeyEvent &>(event));
            });
    }

    void setShortcuts(const ShortcutList &list) {
        shortcuts_.clear();
        for (const auto &item : list) {
            shortcuts_.emplace_back(std::get<0>(item), std::get<1>(item));
        }
        VT_DEBUG() << "got " << shortcuts_.size() << " shortcut(s)";
    }

    // The input context that should receive text, or nullptr if none has focus.
    fcitx::InputContext *target() {
        auto *ic = instance_->mostRecentInputContext();
        if (ic && ic->hasFocus()) {
            return ic;
        }
        return nullptr;
    }

    bool setPreedit(const std::string &text) {
        auto *ic = target();
        if (!ic) {
            return false;
        }
        lastPreeditIc_ = ic->watch();
        fcitx::Text preedit;
        if (!text.empty()) {
            preedit.append(text, fcitx::TextFormatFlag::Underline);
            preedit.setCursor(static_cast<int>(text.size()));
        }
        if (ic->capabilityFlags().test(fcitx::CapabilityFlag::Preedit)) {
            ic->inputPanel().setClientPreedit(preedit);
            ic->updatePreedit();
        } else {
            // Client can't show inline preedit: use fcitx's own panel.
            ic->inputPanel().setPreedit(preedit);
        }
        ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
        return true;
    }

    bool clearPreedit() {
        auto *ic = lastPreeditIc_.get();
        if (!ic) {
            ic = target();
        }
        if (!ic) {
            return false;
        }
        ic->inputPanel().setClientPreedit(fcitx::Text());
        ic->inputPanel().setPreedit(fcitx::Text());
        ic->updatePreedit();
        ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
        lastPreeditIc_.unwatch();
        return true;
    }

    bool commit(const std::string &text) {
        auto *ic = target();
        if (!ic) {
            return false;
        }
        clearPreedit();
        ic->commitString(text);
        VT_DEBUG() << "committed " << text.size() << " bytes";
        return true;
    }

private:
    // Swallows the press, autorepeats and release of a shortcut's main key.
    // Modifier keys are never in the list, so they always pass.
    void onKey(fcitx::KeyEvent &event) {
        const int code = event.rawKey().code() - 8; // XKB keycode -> evdev
        if (code < 0) {
            return;
        }
        const auto ucode = static_cast<uint32_t>(code);
        if (event.isRelease()) {
            if (swallowed_.erase(ucode) > 0) {
                event.filterAndAccept();
            }
            return;
        }
        if (swallowed_.count(ucode) > 0) { // autorepeat
            event.filterAndAccept();
            return;
        }
        const Shortcut pressed{modifierBits(event.rawKey().states()), ucode};
        for (const auto &shortcut : shortcuts_) {
            if (shortcut == pressed) {
                swallowed_.insert(ucode);
                event.filterAndAccept();
                return;
            }
        }
    }

    std::unique_ptr<OutputObject> object_;
    std::vector<Shortcut> shortcuts_;
    std::set<uint32_t> swallowed_;
    std::unique_ptr<fcitx::dbus::ServiceWatcher> serviceWatcher_;
    std::unique_ptr<fcitx::HandlerTableEntry<fcitx::dbus::ServiceWatcherCallback>>
        daemonWatch_;
    std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>> keyWatch_;
    fcitx::TrackableObjectReference<fcitx::InputContext> lastPreeditIc_;
};

std::string OutputObject::ping() { return "fcitx5"; }
bool OutputObject::setPreedit(const std::string &text) {
    return addon_->setPreedit(text);
}
bool OutputObject::clearPreedit() { return addon_->clearPreedit(); }
void OutputObject::setShortcuts(const ShortcutList &list) {
    addon_->setShortcuts(list);
}
bool OutputObject::commit(const std::string &text) {
    return addon_->commit(text);
}

class VoiceTypeFactory : public fcitx::AddonFactory {
public:
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new VoiceTypeAddon(manager->instance());
    }
};

} // namespace

FCITX_ADDON_FACTORY_V2_BACKWARDS(voicetype, VoiceTypeFactory)
