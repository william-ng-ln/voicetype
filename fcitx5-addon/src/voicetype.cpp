// VoiceType fcitx5 addon.
//
// Exposes org.voicetype.Output1 at /org/voicetype/Output on fcitx5's own
// session-bus connection (bus name org.fcitx.Fcitx5). The VoiceType daemon
// calls it to show realtime transcripts as preedit and to commit final text
// into whichever input context currently has focus.

#include <fcitx-utils/dbus/bus.h>
#include <fcitx-utils/dbus/objectvtable.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/textformatflags.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/text.h>
#include <fcitx/userinterface.h>
#include <fcitx-module/dbus/dbus_public.h>

#include <memory>
#include <string>

namespace {

FCITX_DEFINE_LOG_CATEGORY(voicetype_log, "voicetype");
#define VT_DEBUG() FCITX_LOGC(voicetype_log, Debug)
#define VT_WARN() FCITX_LOGC(voicetype_log, Warn)

constexpr char kPath[] = "/org/voicetype/Output";
constexpr char kInterface[] = "org.voicetype.Output1";

class VoiceTypeAddon;

class OutputObject : public fcitx::dbus::ObjectVTable<OutputObject> {
public:
    explicit OutputObject(VoiceTypeAddon *addon) : addon_(addon) {}

    std::string ping();
    bool setPreedit(const std::string &text);
    bool clearPreedit();
    bool commit(const std::string &text);

private:
    VoiceTypeAddon *addon_;
    FCITX_OBJECT_VTABLE_METHOD(ping, "Ping", "", "s");
    FCITX_OBJECT_VTABLE_METHOD(setPreedit, "SetPreedit", "s", "b");
    FCITX_OBJECT_VTABLE_METHOD(clearPreedit, "ClearPreedit", "", "b");
    FCITX_OBJECT_VTABLE_METHOD(commit, "Commit", "s", "b");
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
        }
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
    std::unique_ptr<OutputObject> object_;
    fcitx::TrackableObjectReference<fcitx::InputContext> lastPreeditIc_;
};

std::string OutputObject::ping() { return "fcitx5"; }
bool OutputObject::setPreedit(const std::string &text) {
    return addon_->setPreedit(text);
}
bool OutputObject::clearPreedit() { return addon_->clearPreedit(); }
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
