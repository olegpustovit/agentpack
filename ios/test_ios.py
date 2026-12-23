#!/usr/bin/env python3
"""Fast, offline contracts for the full Rust app's iOS command."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import plistlib
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch

import asc
import ios


def phone(udid="phone-1", transport="wired", modern=True, platform="iOS", kind="iPhone", pairing="paired", reality="physical"):
    hardware = dict(udid=udid, platform=platform, deviceType=kind, reality=reality)
    connection = dict(transportType=transport, pairingState=pairing)
    if modern:
        return dict(identifier="core-" + udid, properties=dict(hardware=hardware, connection=connection))
    return dict(identifier="core-" + udid, hardwareProperties=hardware, connectionProperties=connection)


def inventory(*devices):
    return dict(result=dict(devices=devices))


class IOSCommandTests(unittest.TestCase):
    def setUp(self):
        self._env_patch = patch.dict(ios.os.environ, {"IOS_BUNDLE_ID": ios.BUNDLE_ID, "IOS_TEAM_ID": "", "IOS_DEVICE": "", "IOS_SDK": "iphoneos"})
        self._env_patch.start()

    def tearDown(self):
        self._env_patch.stop()

    def test_usb_selection_handles_both_xcode_schemas_and_ignores_watch_wifi_and_simulators(self):
        for modern in (True, False):
            data = inventory(phone(modern=modern), phone("watch", platform="watchOS", kind="appleWatch"),
                             phone("wifi", transport="localNetwork"), phone("sim", transport="sameMachine", reality="simulated"))
            self.assertEqual(ios.choose_phone(data), "phone-1")
            self.assertEqual(ios.choose_phone(data, "wifi"), "wifi")
            self.assertEqual(ios.choose_phone(data, "core-phone-1"), "phone-1")

    def test_usb_selection_rejects_ambiguous_unpaired_and_invalid_identifiers(self):
        for data in (inventory(), inventory(phone(), phone("phone-2")), inventory(phone(pairing="unpaired")),
                     inventory(phone(udid="bad\n--device")), inventory(phone(platform="tvOS", kind="AppleTV"))):
            with self.assertRaises(ValueError):
                ios.choose_phone(data)
        self.assertEqual(ios.choose_phone(inventory(phone(), phone("phone-2")), "phone-2"), "phone-2")

    def test_simulator_selection_uses_available_ios_devices_and_explicit_shutdown_devices(self):
        device = dict(udid="sim-1", isAvailable=True, state="Booted", deviceTypeIdentifier="com.apple.CoreSimulator.SimDeviceType.iPhone-16e")
        watch = dict(device, udid="watch", deviceTypeIdentifier="com.apple.CoreSimulator.SimDeviceType.Apple-Watch")
        data = dict(devices={"iOS": [device], "watchOS": [watch]})
        self.assertEqual(ios.choose_simulator(data, "simulator"), device)
        device["state"] = "Shutdown"
        self.assertEqual(ios.choose_simulator(data, "sim-1"), device)
        with self.assertRaises(ValueError):
            ios.choose_simulator(data, "simulator")
        self.assertIsNone(ios.choose_simulator(data, "physical-device"))
        with self.assertRaises(ValueError):
            ios.choose_simulator(data, "watch")
        device["state"] = "Booted"
        data["devices"]["iOS"].append(dict(device, udid="sim-2"))
        with self.assertRaises(ValueError):
            ios.choose_simulator(data, "simulator")

    def test_teams_choose_a_unique_valid_team_or_the_project_team_without_guessing(self):
        self.assertEqual(ios.choose_team({"ABCDEFGHIJ"}, None, "0123456789"), "ABCDEFGHIJ")
        self.assertEqual(ios.choose_team(set(), None, "0123456789"), "0123456789")
        self.assertEqual(ios.choose_team({"ABCDEFGHIJ", "0123456789"}, None, "0123456789"), "0123456789")
        self.assertEqual(ios.choose_team(set(), "ABCDEFGHIJ", None), "ABCDEFGHIJ")
        for teams, requested in (({"ABCDEFGHIJ", "0123456789"}, None), (set(), "bad\nTEAMID"), (set(), None)):
            with self.assertRaises(ValueError):
                ios.choose_team(teams, requested, None)

    def test_certificate_team_comes_from_ou_of_a_valid_identity_not_the_common_name(self):
        certificate = b"-----BEGIN CERTIFICATE-----\nvalid\n-----END CERTIFICATE-----"
        old = b"-----BEGIN CERTIFICATE-----\nexpired\n-----END CERTIFICATE-----"
        digest = hashlib.sha1(b"valid-der").hexdigest().upper()

        def output(command, **kwargs):
            if command[0] == "security":
                return f'  1) {digest} "Apple Development: Person (NOTATEAMID)"\n'
            if "-outform" in command:
                return b"valid-der" if kwargs["input"] == certificate else b"expired-der"
            self.assertEqual(kwargs["input"], certificate, "expired/unavailable identities must be ignored")
            return b"subject=\n    CN=Apple Development: Person (NOTATEAMID)\n    OU = ABCDEFGHIJ\n"

        with patch.object(ios.subprocess, "check_output", side_effect=output), patch.object(ios.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout=certificate + old)):
            self.assertEqual(ios.development_teams(), {"ABCDEFGHIJ"})
        with patch.object(ios.subprocess, "check_output", return_value=""), patch.object(ios.subprocess, "run") as certificates:
            self.assertEqual(ios.development_teams(), set())
            certificates.assert_not_called()

    def test_build_commands_use_the_full_static_rust_app_and_xcode_automatic_signing(self):
        for sdk, team, profile, counting in (("iphoneos", "ABCDEFGHIJ", "release", False), ("iphoneos", None, "debug", False), ("iphonesimulator", None, "debug", False), ("iphonesimulator", None, "release", True)):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                shared = root / "shared"
                shared.mkdir()
                (root / "rustlibs").mkdir()
                for name in ("rustlibs/Cargo.toml", "pxui/Cargo.toml", "pxui/packaging/build-sdl-ios.sh", "pxui/packaging/sdl3.lock", f"shared/sdl-{sdk}/lib/libSDL3.a"):
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.touch()
                with patch.object(ios, "ROOT", root), patch.object(ios, "target_root", return_value=shared.resolve()), patch.object(ios.subprocess, "check_call") as call, patch.object(ios.subprocess, "check_output", return_value="\n".join(ios.TARGETS.values())), patch.object(ios, "verify_bundle"), patch.object(ios, "verify_executable_size") as size, patch.object(ios, "verify_push_environment") as push, contextlib.redirect_stdout(io.StringIO()):
                    device = "sim-1" if sdk == "iphonesimulator" else "phone-1" if team else None
                    bundle = ios.build(sdk, profile, ios.BUNDLE_ID, device, team, counting=counting)
                built = "app" if sdk == "iphoneos" and profile == "release" else profile
                if built == "app":
                    size.assert_called_once_with(shared.resolve() / ios.TARGETS[sdk] / built / "agentpack-app")
                else:
                    size.assert_not_called()
                self.assertEqual(push.call_count, int(team is not None))
                if team:
                    push.assert_called_once_with(bundle, "development")
                *entitlements, cargo, xcode = [entry.args[0] for entry in call.call_args_list]
                if sdk == "iphonesimulator":
                    plist = shared.resolve() / "ios-simulator-entitlements" / f"{ios.BUNDLE_ID}.plist"
                    self.assertEqual(plistlib.loads(plist.read_bytes()), {"application-identifier": f"0000000000.{ios.BUNDLE_ID}"})
                    self.assertEqual(entitlements, [["/usr/bin/derq", "query", "-f", "xml", "-i", str(plist), "-o", str(plist.with_suffix(".der")), "--raw"]])
                    self.assertEqual(cargo[1], "rustc")
                    self.assertIn("link-arg=-Wl,-sectcreate,__TEXT,__entitlements", cargo)
                    self.assertIn("link-arg=-Wl,-sectcreate,__TEXT,__ents_der", cargo)
                else:
                    self.assertEqual(entitlements, [])
                    self.assertEqual(cargo[1], "build")
                self.assertIn("app_bin", cargo)
                self.assertEqual(cargo[cargo.index("--bin") + 1], "agentpack-app")
                features = "pxui/static,fixtures" if profile == "debug" else "pxui/static"
                self.assertEqual(cargo[cargo.index("--features") + 1], features + (",counting" if counting else ""))
                self.assertEqual(cargo[cargo.index("--target") + 1], ios.TARGETS[sdk])
                self.assertEqual(cargo[cargo.index("--profile") + 1] if "--profile" in cargo else "debug", built)
                self.assertEqual(call.call_args_list[-2].kwargs["env"]["CARGO_TARGET_DIR"], str(shared.resolve()))
                self.assertEqual(xcode[xcode.index("-derivedDataPath") + 1], str(shared.resolve() / "ios"))
                self.assertIn(f"AGENTPACK_RUST_EXECUTABLE={shared.resolve() / ios.TARGETS[sdk] / built / 'agentpack-app'}", xcode)
                if team:
                    self.assertIn("DEVELOPMENT_TEAM=ABCDEFGHIJ", xcode)
                    self.assertIn("-allowProvisioningUpdates", xcode)
                    self.assertIn("-allowProvisioningDeviceRegistration", xcode)
                    self.assertIn("id=phone-1", xcode)
                elif sdk == "iphoneos":
                    self.assertIn("CODE_SIGNING_ALLOWED=NO", xcode)
                    self.assertIn("-unsigned", str(bundle))
                else:
                    self.assertIn("CODE_SIGN_IDENTITY=-", xcode)
                    self.assertEqual(xcode[xcode.index("-destination") + 1], "generic/platform=iOS Simulator")
                self.assertEqual(bundle.name, "Agentpack.app")

    def test_bundle_verification_rejects_wrong_binary_platform_and_external_dylibs(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory) / "Agentpack.app"
            bundle.mkdir()
            with (bundle / "Info.plist").open("wb") as stream:
                plistlib.dump(dict(CFBundleIdentifier=ios.BUNDLE_ID, CFBundleExecutable="agentpack-app", MinimumOSVersion="18.0", ITSAppUsesNonExemptEncryption=False, CFBundleIcons={"CFBundlePrimaryIcon": {}}), stream)
            (bundle / "PrivacyInfo.xcprivacy").touch()
            for failure in (None, "uuid", "platform", "dylib", "profile"):
                def output(command, **_):
                    if "dwarfdump" in command:
                        uuid = "WRONG" if failure == "uuid" and str(bundle) in command[-1] else "SAME"
                        return f"UUID: {uuid} (arm64) {command[-1]}\n"
                    if "vtool" in command:
                        return "platform IOS\nminos 18.0\n" if failure in ("platform", "profile") else "platform IOSSIMULATOR\nminos 18.0\n"
                    return "agentpack-app:\n\t" + ("@rpath/libpxui.dylib" if failure == "dylib" else "/usr/lib/libSystem.B.dylib") + " (compatibility version 1)\n"
                with patch.object(ios.subprocess, "check_output", side_effect=output), patch.object(ios.subprocess, "check_call") as call:
                    if failure:
                        messages = {"uuid": "built Rust", "platform": "wrong iOS", "dylib": "system dylibs", "profile": "provisioning profile"}
                        with self.assertRaisesRegex(ValueError, messages[failure]):
                            ios.verify_bundle(bundle, Path(directory) / "rust-binary", "iphoneos" if failure == "profile" else "iphonesimulator", ios.BUNDLE_ID, True)
                    else:
                        ios.verify_bundle(bundle, Path(directory) / "rust-binary", "iphonesimulator", ios.BUNDLE_ID, True)
                        self.assertIn("codesign", call.call_args.args[0])

    def test_shipping_bundle_id_and_invalid_ids_are_rejected_before_device_or_build_work(self):
        for identifier in ("bad\nPRODUCT_NAME=x", "com..example", "com.example.", "not/a/bundle"):
            with patch.object(ios.sys, "argv", ["ios.py", "run", "--bundle-id", identifier]), patch.object(ios, "resolve_device") as discover, patch.object(ios, "build") as build, contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    ios.main()
                discover.assert_not_called()
                build.assert_not_called()

    def test_stripped_device_executable_size_budget(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            budgets = root / "scripts/app-size-budget.txt"
            budgets.parent.mkdir()
            binary = root / "agentpack-app"

            def strip(command):
                self.assertEqual(command[:5], ["xcrun", "strip", "-S", "-x", "-o"])
                self.assertEqual(Path(command[-1]), binary)
                Path(command[-2]).write_bytes(b"stripped")

            with patch.object(ios, "ROOT", root), patch.object(ios.subprocess, "check_call", side_effect=strip), contextlib.redirect_stdout(io.StringIO()):
                budgets.write_text("ios-arm64 pending\n")
                with self.assertRaisesRegex(ValueError, "size 8 bytes. Record the ios-arm64 budget"):
                    ios.verify_executable_size(binary)
                budgets.write_text("ios-arm64 8\n")
                ios.verify_executable_size(binary)
                budgets.write_text("ios-arm64 7\n")
                with self.assertRaisesRegex(ValueError, "8 > 7 bytes"):
                    ios.verify_executable_size(binary)

    def test_archive_requires_distribution_and_versions(self):
        cases = (
            (["build", "--distribution", "app-store"], False),
            (["archive", "--distribution", "app-store"], False),
            (["archive", "--distribution", "app-store", "--marketing-version", "1.2.3", "--build-number", "7"], True),
        )
        for argv, accepted in cases:
            with patch.object(ios.sys, "argv", ["ios.py"] + argv), patch.object(ios.sys, "platform", "darwin"), patch.object(ios, "archive") as archive, patch.object(ios, "build") as build, contextlib.redirect_stderr(io.StringIO()):
                if accepted:
                    with patch.object(ios.sys, "platform", "darwin"):
                        ios.main()
                    archive.assert_called_once_with(ios.BUNDLE_ID, "1.2.3", "7", False)
                else:
                    with self.assertRaises(SystemExit):
                        ios.main()
                    archive.assert_not_called()
                build.assert_not_called()

    def test_archive_signs_with_the_api_key_and_exports_for_app_store_connect(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            key = root / "AuthKey_TESTKEY123.p8"
            key.touch()
            (root / "ios").mkdir(parents=True)
            (root / "ios/Agentpack.xcconfig").write_text("DEVELOPMENT_TEAM = ABCDEFGHIJ\n")
            options = []
            def call(command, **_):
                if "-exportArchive" in command:
                    options.append(plistlib.loads(Path(command[command.index("-exportOptionsPlist") + 1]).read_bytes()))
                if "archive" == command[-1]:
                    app = Path(command[command.index("-archivePath") + 1]) / "Products/Applications/Agentpack.app"
                    app.mkdir(parents=True)
                    (app / "Info.plist").write_bytes(plistlib.dumps(dict(CFBundleShortVersionString="1.2.3", CFBundleVersion="7")))
            env = {"ASC_KEY_ID": "TESTKEY123", "ASC_ISSUER_ID": "issuer-uuid", "ASC_KEY_PATH": str(key)}
            with patch.dict(ios.os.environ, env), patch.object(ios, "ROOT", root), patch.object(ios, "PROJECT", root / "ios/Agentpack.xcodeproj"), patch.object(ios, "target_root", return_value=root), patch.object(ios, "rust_executable", return_value=root / "agentpack-app"), patch.object(ios, "verify_bundle") as verify, patch.object(ios, "verify_push_environment") as push, patch.object(ios.subprocess, "check_call", side_effect=call) as calls, contextlib.redirect_stdout(io.StringIO()):
                ios.archive(ios.BUNDLE_ID, "1.2.3", "7", upload=True)
            archive, export, unpack, send = [entry.args[0] for entry in calls.call_args_list]
            self.assertEqual(unpack[0], "ditto")
            for command in (archive, export, send):
                self.assertEqual(command[command.index("-authenticationKeyID") + 1], "TESTKEY123")
                self.assertEqual(command[command.index("-authenticationKeyIssuerID") + 1], "issuer-uuid")
                self.assertIn("-allowProvisioningUpdates", command)
            self.assertIn(f"PRODUCT_BUNDLE_IDENTIFIER={ios.BUNDLE_ID}", archive)
            self.assertIn("MARKETING_VERSION=1.2.3", archive)
            self.assertIn("CURRENT_PROJECT_VERSION=7", archive)
            self.assertIn("DEVELOPMENT_TEAM=ABCDEFGHIJ", archive)
            self.assertTrue(verify.call_args.kwargs["signed"])
            self.assertIn("AGENTPACK_APS_ENVIRONMENT=production", archive)
            self.assertEqual(push.call_args.args[1], "production")
            self.assertEqual(push.call_args.args[0].parent.name, "Payload")
            self.assertEqual([(row["method"], row["destination"], row["teamID"]) for row in options], [("app-store-connect", step, "ABCDEFGHIJ") for step in ("export", "upload")])
            self.assertTrue(calls.call_args_list[1].kwargs["env"]["PATH"].startswith("/usr/bin:/bin:"))
            with patch.dict(ios.os.environ, {"ASC_KEY_ID": "", "ASC_ISSUER_ID": ""}), self.assertRaisesRegex(ValueError, "ASC_KEY_ID"):
                ios.archive(ios.BUNDLE_ID, "1.2.3", "7", upload=False)
            with self.assertRaisesRegex(ValueError, "marketing-version"):
                ios.archive(ios.BUNDLE_ID, "1.2", "seven", upload=False)

    def test_invalid_sdk_default_fails_before_build(self):
        with patch.dict(ios.os.environ, {"IOS_SDK": "not-an-ios-sdk"}), patch.object(ios.sys, "argv", ["ios.py", "build"]), patch.object(ios, "build") as build, contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                ios.main()
            build.assert_not_called()

    def test_run_installs_before_launch_and_forwards_app_arguments_without_shell_expansion(self):
        for sdk in ios.TARGETS:
            with patch.object(ios.sys, "argv", ["ios.py", "run", "--", "--smoke-test", "literal$(value)"]), patch.object(ios.sys, "platform", "darwin"), patch.object(ios.os, "chdir"), patch.object(ios, "resolve_device", return_value=(sdk, "device-id")), patch.object(ios, "development_teams", return_value={"ABCDEFGHIJ"}), patch.object(ios, "build", return_value=Path("Agentpack.app")), patch.object(ios.subprocess, "check_call") as call, contextlib.redirect_stdout(io.StringIO()):
                ios.main()
            commands = [entry.args[0] for entry in call.call_args_list]
            self.assertIn("install", commands[0])
            self.assertIn("launch", commands[1])
            self.assertEqual(commands[1][-2:], ["--smoke-test", "literal$(value)"])
            self.assertIn(ios.BUNDLE_ID, commands[1])

    def test_run_counting_chat_probe_opens_the_simulator_console(self):
        argv = ["ios.py", "run", "--counting", "--", "--performance-long-chat"]
        for output in ("PERF long-chat passed", "PXUI iOS: RSS 124.4 MiB exceeds the budget"):
            with self.subTest(output=output), patch.object(ios.sys, "argv", argv), patch.object(ios.sys, "platform", "darwin"), patch.object(ios.os, "chdir"), patch.object(ios, "resolve_device", return_value=("iphonesimulator", "device-id")), patch.object(ios, "build", return_value=Path("Agentpack.app")) as build, patch.object(ios.subprocess, "check_call"), patch.object(ios.subprocess, "run", return_value=ios.subprocess.CompletedProcess([], 0, output)) as run, contextlib.redirect_stdout(io.StringIO()):
                if output.startswith("PERF"):
                    ios.main()
                else:
                    with self.assertRaisesRegex(ValueError, "probe did not pass"):
                        ios.main()
            self.assertTrue(build.call_args.kwargs["counting"])
            launch = run.call_args.args[0]
            self.assertIn("--console-pty", launch)
            self.assertEqual(launch[-1], "--performance-long-chat")


class PushCapabilityTests(unittest.TestCase):
    def test_signing_checks_both_the_profile_and_signature(self):
        signature = plistlib.dumps({"aps-environment": "production"})
        profile = plistlib.dumps({"Entitlements": {"aps-environment": "development"}})
        with patch.object(ios.subprocess, "check_output", side_effect=[signature, profile]):
            with self.assertRaisesRegex(ValueError, "must enable production APNs"):
                ios.verify_push_environment(Path("Agentpack.app"), "production")

    def test_wait_exits_nonzero_for_rejected_builds(self):
        for state in ("VALID", "FAILED", "INVALID"):
            build = {"attributes": {"processingState": state}}
            with self.subTest(state=state), patch.object(asc, "find_build", return_value=build), patch.object(asc.sys, "argv", ["asc.py", "wait", "IOS", "1.2.3", "7"]), contextlib.redirect_stdout(io.StringIO()):
                if state == "VALID":
                    asc.main()
                else:
                    with self.assertRaisesRegex(SystemExit, state):
                        asc.main()

    def test_a_build_number_used_by_an_older_version_is_not_mistaken_for_this_one(self):
        with patch.object(asc, "app_id", return_value="app"), patch.object(asc, "builds", return_value=[("old", "1.2.2"), ("new", "1.2.3")]):
            self.assertEqual(asc.find_build("IOS", "1.2.3", "1"), "new")
            self.assertIsNone(asc.find_build("IOS", "1.2.4", "1"))

    def test_testflight_rejects_unprocessed_builds(self):
        for state in ("PROCESSING", "FAILED", "INVALID"):
            build = {"id": "build", "attributes": {"processingState": state}}
            with self.subTest(state=state), patch.object(asc, "find_build", return_value=build), patch.object(asc, "call") as call:
                with self.assertRaisesRegex(SystemExit, state):
                    asc.testflight("IOS", "1.2.3", "7", "notes.txt")
                call.assert_not_called()

    def test_testflight_adds_the_build_only_to_internal_groups_that_do_not_take_every_build(self):
        group = lambda name, internal, every: {"id": name, "attributes": {"name": name, "isInternalGroup": internal, "hasAccessToAllBuilds": every}}
        groups = [group("outside", False, False), group("every", True, True), group("chosen", True, False)]
        build = {"id": "build", "attributes": {"processingState": "VALID"}}
        with contextlib.redirect_stdout(io.StringIO()), patch.object(asc, "find_build", return_value=build), patch.object(asc, "app_id", return_value="app"), patch.object(asc.Path, "read_text", return_value="Notes"), patch.object(asc, "call", side_effect=lambda method, path, *args, **kwargs: {"data": groups if path == "betaGroups" else []}) as call:
            asc.testflight("IOS", "1.2.3", "7", "notes.txt")
        self.assertEqual([args.args[1] for args in call.call_args_list if "relationships/builds" in args.args[1]], ["betaGroups/chosen/relationships/builds"])

    def test_preflight_makes_the_internal_group_a_release_needs(self):
        bundle = {"id": "bundle", "attributes": {"identifier": asc.BUNDLE_ID}}
        replies = {"bundleIds": [bundle], "bundleIds/bundle/bundleIdCapabilities": [{"attributes": {"capabilityType": "PUSH_NOTIFICATIONS"}}], "betaGroups": [], "users": []}
        with contextlib.redirect_stdout(io.StringIO()), patch.object(asc, "app_id", return_value="app"), patch.object(asc, "call", side_effect=lambda method, path, *args, **kwargs: {"data": {"id": "made", "attributes": {}} if method == "POST" else replies[path]}) as call:
            asc.preflight()
        made = [args.args[2]["data"] for args in call.call_args_list if args.args[0] == "POST"]
        self.assertEqual([(group["type"], group["attributes"]["isInternalGroup"], group["relationships"]["app"]["data"]["id"]) for group in made], [("betaGroups", True, "app")])
        # Apple refuses a limit on this relationship.
        self.assertIn(unittest.mock.call("GET", "bundleIds/bundle/bundleIdCapabilities"), call.call_args_list)

    def test_reads_are_repeated_while_apple_is_busy_and_writes_never_are(self):
        def refused(code, body=b"<html>"):
            return asc.urllib.error.HTTPError("https://apple.test", code, "", {}, io.BytesIO(body))
        answer = io.BytesIO(b'{"data": 1}')
        with patch.object(asc, "token", return_value="t"), patch.object(asc.time, "sleep") as sleep, patch.object(asc.urllib.request, "urlopen", side_effect=[refused(503), asc.urllib.error.URLError("down"), answer]):
            self.assertEqual(asc.call("GET", "builds"), {"data": 1})
            self.assertEqual(sleep.call_count, 2)
        for method, code in (("POST", 503), ("GET", 400)):
            with self.subTest(method=method), patch.object(asc, "token", return_value="t"), patch.object(asc.time, "sleep") as sleep, patch.object(asc.urllib.request, "urlopen", side_effect=[refused(code)]):
                with self.assertRaisesRegex(SystemExit, f"HTTP {code}"):
                    asc.call(method, "builds")
                sleep.assert_not_called()

    def test_enable_push_upserts_the_exact_bundle(self):
        bundle = {"id": "bundle", "attributes": {"identifier": asc.BUNDLE_ID}}
        capability = {"attributes": {"capabilityType": "PUSH_NOTIFICATIONS"}}
        with contextlib.redirect_stdout(io.StringIO()), patch.object(asc, "call") as call:
            call.side_effect = [{"data": [bundle]}, {"data": []}, {}, {"data": [bundle]}, {"data": [capability]}]
            asc.enable_push()
            asc.enable_push()
        writes = [entry for entry in call.call_args_list if entry.args[0] == "POST"]
        self.assertEqual(len(writes), 1)
        data = writes[0].kwargs["body"]["data"]
        self.assertEqual(data["attributes"]["capabilityType"], "PUSH_NOTIFICATIONS")
        self.assertEqual(data["relationships"]["bundleId"]["data"]["id"], "bundle")


if __name__ == "__main__":
    unittest.main()
