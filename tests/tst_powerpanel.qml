pragma ComponentBehavior: Bound

import QtQuick
import QtTest
import "../plasma" as CorePilot

Item {
    width: 460
    height: 550

    CorePilot.PowerPanel {
        id: panel
        anchors.centerIn: parent
        dataState: ({})
    }
    SignalSpy {
        id: commands
        target: panel
        signalName: "command"
    }

    TestCase {
        name: "PowerPanel"
        when: windowShown

        function state(extra) {
            panel.dataState = Object.assign({
                profiles: ["性能优先", "日常均衡", "安静节能", "电池续航"],
                customProfiles: ["工作室", "渲染"],
                title: "日常均衡", selected: "日常均衡",
                summary: "已接通电源", cpu: 24, gpu: 0
            }, extra)
        }

        function control(name) {
            const widget = findChild(panel, name)
            verify(widget && widget.visible, name)
            return widget
        }

        function choose(combo, index) {
            mouseClick(combo)
            tryVerify(() => combo.popup.opened)
            const list = combo.popup.contentItem
            tryVerify(() => list.itemAtIndex(index) !== null)
            mouseClick(list.itemAtIndex(index))
            tryVerify(() => !combo.popup.visible)
        }

        function init() {
            panel.discardDraft()
            state({})
            commands.clear()
        }

        function test_customProfiles() {
            for (const name of panel.profiles) {
                const card = control("profile:" + name)
                verify(card.background.radius > 0)
                compare(card.checked, name === "日常均衡")
            }
            const combo = control("customProfileBox")
            state({customProfiles: []})
            tryCompare(combo, "enabled", false)
            state({})
            tryCompare(combo, "count", 2)
            verify(combo.enabled)
            choose(combo, 1)
            compare(commands.signalArguments[0][0], "profile")
            compare(commands.signalArguments[0][1], "渲染")
            state({selected: "渲染", title: "渲染"})
            tryCompare(combo, "displayText", "渲染")
            state({pending: true, seconds: 23})
            verify(!combo.enabled)
        }

        function test_duration() {
            const duration = control("fanDuration")
            const apply = control("applyFansButton")
            compare(duration.currentValue, 0)
            compare(duration.displayText, "不限时")
            verify(control("fanFrame").background.radius > 0)
            state({pending: true, temporary: true, fanDuration: 900, seconds: 550})
            tryCompare(duration, "currentValue", 900)
            verify(!apply.enabled)
            choose(duration, 0)
            verify(apply.enabled)
            commands.clear()
            mouseClick(apply)
            compare(commands.signalArguments[0][0], "fans")
            compare(JSON.parse(commands.signalArguments[0][1]), {seconds: 0, cpu: 24})
            state({pending: true, temporary: true, fanDuration: 0, unlimited: true})
            tryCompare(apply, "enabled", false)
            verify(control("pendingStatus").text.includes("不限时"))
            choose(duration, 3)
            commands.clear()
            mouseClick(apply)
            compare(JSON.parse(commands.signalArguments[0][1]), {seconds: 1800, cpu: 24})
        }
    }
}
