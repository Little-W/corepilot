pragma ComponentBehavior: Bound

import QtQuick
import QtTest
import "../plasma" as CorePilot

Item {
    width: 460
    height: 640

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
                summary: "已接通电源", cpu: 24, gpu: 0, fanSequence: 0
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

        function fanRequests() {
            return commands.signalArguments.filter(row => row[0] === "fans").map(row => JSON.parse(row[1]))
        }

        function test_duration() {
            // Clearing a pending trial puts the duration row back into the layout.
            verify(waitForRendering(panel))
            const duration = control("fanDuration")
            verify(duration.enabled)
            compare(duration.currentValue, 0)
            verify(control("duration:0").checked)
            compare(control("duration:0").text, "不限时")
            verify(control("fanFrame").background.radius > 0)
            mouseClick(control("duration:900"))
            compare(duration.currentValue, 900)
            compare(fanRequests().length, 0)
            state({pending: true, temporary: true, fanDuration: 900, seconds: 550})
            tryCompare(duration, "currentValue", 900)
            mouseClick(control("duration:0"))
            compare(fanRequests(), [{seconds: 0, cpu: 24}])
            state({pending: true, temporary: true, fanDuration: 0, unlimited: true, fanSequence: 1})
            verify(control("pendingStatus").text.includes("不限时"))
            mouseClick(control("duration:1800"))
            compare(fanRequests()[1], {seconds: 1800, cpu: 24})
        }

        function test_panelText() {
            const title = control("panelHeading")
            compare(title.renderType, Text.NativeRendering)
            verify(title.font.weight <= Font.Medium)
            const summary = control("powerSummary")
            compare(summary.renderType, Text.NativeRendering)
            verify(summary.font.pixelSize >= 12)
            for (const name of panel.profiles) {
                const label = control("profile:" + name).contentItem.children[1]
                compare(label.font.weight, Font.Normal)
                compare(label.renderType, Text.NativeRendering)
            }
        }

        function test_tooltipColors() {
            function luminance(color) {
                function linear(c) {
                    return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4)
                }
                return 0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
            }
            for (const name of ["backButton", "pinButton", "settingsButton", "profile:性能优先"]) {
                const button = control(name)
                const tip = findChild(button, "panelToolTip")
                verify(tip !== null, name)
                compare(tip.contentItem.text, button.text)
                compare(tip.contentItem.renderType, Text.NativeRendering)
                const text = luminance(tip.contentItem.color)
                const background = luminance(tip.background.color)
                verify(tip.background.color.a > 0.95)
                verify((Math.max(text, background) + 0.05) / (Math.min(text, background) + 0.05) >= 4.5)
            }
            const close = control("backButton")
            const tip = findChild(close, "panelToolTip")
            mouseMove(close, close.width / 2, close.height / 2)
            tryVerify(() => tip.opened)
            verify(tip.contentItem.width >= tip.contentItem.implicitWidth)
            mouseMove(panel, 1, 1)
            tryVerify(() => !tip.visible)
        }

        function test_layoutAndSliders() {
            waitForRendering(panel)
            const overview = control("overviewScroll")
            verify(overview.contentHeight <= overview.availableHeight + 1)
            const frame = control("fanFrame")
            verify(frame.background.color.a < 1 && frame.background.color.a > 0)
            const cpu = control("cpuSlider")
            const gpu = control("gpuSlider")
            compare(cpu.width, gpu.width)
            for (const slider of [cpu, gpu]) {
                verify(slider.height >= 28)
                compare(slider.background.height, 4)
                compare(slider.handle.height, slider.handle.width)
                verify(slider.handle.height >= 18)
            }
            for (const seconds of [0, 300, 900, 1800]) {
                const button = control("duration:" + seconds)
                mouseClick(button)
                verify(button.checked)
                compare(control("fanDuration").currentValue, seconds)
            }
            compare(fanRequests().length, 0)
            mouseClick(control("pinButton"))
            verify(panel.pinned)
            mouseClick(control("pinButton"))
            verify(!panel.pinned)
        }

        function test_liveReadingsWhileDragging() {
            const slider = control("gpuSlider")
            waitForRendering(panel)
            mousePress(slider, 10, slider.height / 2)
            mouseMove(slider, slider.width / 2, slider.height / 2)
            state({gpuText: "54 °C · 3500 RPM"})
            verify(slider.pressed)
            verify(control("gpuBoost").text.startsWith("+"))
            compare(fanRequests().length, 0)
            mouseRelease(slider, slider.width / 2, slider.height / 2)
            compare(fanRequests().length, 1)
            const boost = fanRequests()[0].gpu
            verify(Math.abs(boost - 128) <= 2)
            state({gpu: boost, pending: true, temporary: true, unlimited: true, fanSequence: 1})
            compare(slider.value, boost)
            verify(control("duration:0").checked)
        }

        function test_liveReadingsWhileChoosingProfile() {
            waitForRendering(panel)
            const card = control("profile:性能优先")
            mousePress(card)
            state({cpuText: "55 °C · 2850 RPM"})
            waitForRendering(panel)
            const current = control("profile:性能优先")
            verify(current.pressed)
            mouseRelease(current)
            compare(commands.count, 1)
            compare(commands.signalArguments[0][0], "profile")
            compare(commands.signalArguments[0][1], "性能优先")
        }

        function test_sliderReleaseAndError() {
            const slider = control("cpuSlider")
            waitForRendering(panel)
            const y = slider.height / 2
            mousePress(slider, slider.width / 10, y)
            mouseMove(slider, slider.width / 3, y)
            mouseMove(slider, slider.width / 2, y)
            compare(fanRequests().length, 0)
            mouseRelease(slider, slider.width / 2, y)
            compare(fanRequests().length, 1)
            verify(Math.abs(fanRequests()[0].cpu - 128) <= 2)
            compare(fanRequests()[0].seconds, 0)
            state({working: true, fanSequence: 1})
            verify(!slider.enabled)
            state({fanSequence: 1, message: "风扇不可用"})
            tryCompare(slider, "value", 24)
            compare(fanRequests().length, 1)
            mouseClick(control("autoFansButton"))
            compare(fanRequests()[1], {cpu: 0, seconds: 0})
        }

        function test_disabledFanActionText() {
            const button = control("autoFansButton")
            verify(button.enabled)
            fuzzyCompare(button.contentItem.color, panel.ink, 1 / 255)
            state({cpu: 0, gpu: 0})
            verify(!button.enabled)
            compare(button.contentItem.text, "双风扇自动")
            compare(button.opacity * button.contentItem.opacity, 1)
            fuzzyCompare(button.contentItem.color, panel.ink, 1 / 255)
            mouseClick(button)
            compare(fanRequests().length, 0)
            state({gpu: 72})
            verify(button.enabled)
            fuzzyCompare(button.contentItem.color, panel.ink, 1 / 255)
        }

        function test_autoAndRestore() {
            state({gpu: 72, temporary: true, pending: true, fanDuration: 300})
            mouseClick(control("autoFansButton"))
            compare(fanRequests(), [{cpu: 0, gpu: 0, seconds: 300}])
            state({cpu: 0, gpu: 0, temporary: true, pending: true, fanDuration: 300, fanSequence: 1})
            commands.clear()
            mouseClick(control("revertButton"))
            compare(commands.signalArguments[0][0], "revert")
        }

        function test_manualTrialRemainsInMainWindow() {
            state({pending: true, seconds: 25})
            verify(!findChild(panel, "revertButton").visible)
            verify(!findChild(panel, "pendingStatus").visible)
            verify(!control("cpuSlider").enabled)
            verify(!control("profile:性能优先").enabled)
            compare(commands.count, 0)
        }
    }
}
