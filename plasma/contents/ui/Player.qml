pragma ComponentBehavior: Bound

import QtQuick
import org.kde.plasma.workspace.dbus as DBus

Loader {
    id: root
    property bool monitorPosition: false
    readonly property bool online: watcher.registered
    readonly property string message: !online ? "CloudWave закрыт"
        : !track ? "Трек не выбран" : playing ? "Воспроизведение" : "На паузе"
    readonly property Session connection: item as Session
    readonly property var props: connection?.properties ?? ({})
    readonly property var metadata: connection?.snapshot ?? ({})
    readonly property string track: String(metadata["mpris:trackid"] ?? "")
    readonly property string title: String(metadata["xesam:title"] ?? "")
    readonly property string artist: (metadata["xesam:artist"] ?? []).join(", ")
    readonly property string cover: String(metadata["mpris:artUrl"] ?? "")
    readonly property bool playing: String(props.PlaybackStatus) === "Playing"
    readonly property bool available: track !== "" && !!props.CanControl
    readonly property real duration: Number(metadata["mpris:length"] ?? 0)
    readonly property real position: Number(props.Position ?? 0)
    readonly property bool seekable: available && !!props.CanSeek && duration > 0
    readonly property string path: "/org/mpris/MediaPlayer2"
    readonly property string playerInterface: "org.mpris.MediaPlayer2.Player"

    DBus.DBusServiceWatcher {
        id: watcher
        busType: DBus.BusType.Session
        watchedService: "org.mpris.MediaPlayer2.CloudWave"
    }

    // Drop the property cache with the owner, including the previous track ID.
    active: online
    sourceComponent: Session {}
    component Session: DBus.Properties {
        busType: DBus.BusType.Session
        service: watcher.watchedService
        path: root.path
        iface: root.playerInterface
        // Plasma 6.8 unpacks nested dictionaries in GetAll, but not in the signal.
        property var snapshot: ({})
        onRefreshed: snapshot = properties.Metadata ?? ({})
        onPropertiesChanged: (iface, changed) => {
            if ("Metadata" in changed) updateAll()
        }
    }

    // MPRIS excludes Position from PropertiesChanged, even for paused seeks.
    Timer {
        running: root.monitorPosition && root.online
        interval: 1000
        repeat: true
        triggeredOnStart: true
        onTriggered: if (root.track) root.connection?.update("Position")
    }

    function command(method, args = []) {
        if (!online) return
        DBus.SessionBus.asyncCall({
            service: watcher.watchedService, path: path,
            iface: method === "Raise" ? "org.mpris.MediaPlayer2" : playerInterface,
            member: method, arguments: args
        })
    }

    function seek(id, value) {
        if (seekable && id === track)
            command("SetPosition", [new DBus.objectPath(id), new DBus.int64(Math.round(value))])
    }

    function open() {
        if (online) command("Raise")
        else Qt.openUrlExternally("cloudwave://open")
    }
}
