#!/usr/bin/env python3
"""Build, sign, install and launch the full Rust executable, with no native UI launcher.

Keep optimized debug Rust/SDL products in shared target/ and Xcode products in target/ios.
Verify Cargo UUID, arm64, device/simulator platform, iOS 18 floor and system-only dylibs.
Simulator signing is ad hoc; physical signing uses automatic provisioning and certificate OU,
never a CN suffix. Support both devicectl schemas; choose only paired wired iPhone/iPad devices.
Explicit IOS_DEVICE=simulator selects a booted iOS simulator; ambiguity requires an explicit ID.
Keep unsigned and signed device products separate. Reuse icons/privacy resources, retain the
shipping Swift app and refuse its bundle ID except in the explicit App Store release mode
(`archive --distribution app-store`), which signs with the App Store Connect API key.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PROJECT = ROOT / "ios/Agentpack.xcodeproj"
BUNDLE_ID = "space.microapps.agentpack"

SIMCTL_BIN = Path("/Library/Developer/PrivateFrameworks/CoreSimulator.framework/Versions/A/Resources/bin/simctl")


def simctl_argv():
    if SIMCTL_BIN.is_file():
        return [str(SIMCTL_BIN)]
    return ["xcrun", "simctl"]


TARGETS = {"iphoneos": "aarch64-apple-ios", "iphonesimulator": "aarch64-apple-ios-sim"}


def target_root():
    raw = os.environ.get("CARGO_TARGET_DIR")
    if raw:
        return Path(raw).resolve()
    return (ROOT / "rustlibs/target").resolve()


def choose_phone(inventory, requested=None):
    phones = []
    for device in inventory["result"]["devices"]:
        properties = device.get("properties", {})
        hardware = properties.get("hardware", device.get("hardwareProperties", {}))
        connection = properties.get("connection", device.get("connectionProperties", {}))
        if (hardware.get("platform") != "iOS" or hardware.get("deviceType") not in ("iPhone", "iPad")
                or hardware.get("reality") == "simulated" or connection.get("pairingState") != "paired"):
            continue
        udid = hardware.get("udid")
        if not isinstance(udid, str) or not re.fullmatch(r"[A-Za-z0-9-]+", udid):
            continue
        if requested:
            if requested not in (udid, device.get("identifier")):
                continue
        elif connection.get("transportType") != "wired":
            continue
        phones.append(udid)
    if len(phones) != 1:
        if phones:
            raise ValueError("Multiple iOS devices: set IOS_DEVICE to one of " + ", ".join(phones))
        raise ValueError("No paired USB iPhone/iPad found. Connect and unlock it, trust this Mac and enable Developer Mode. "
                         "IOS_DEVICE=simulator explicitly selects a booted simulator.")
    return phones[0]


def choose_simulator(inventory, requested):
    matches = []
    for group in inventory["devices"].values():
        for device in group:
            phone = device.get("deviceTypeIdentifier", "").split(".")[-1].startswith(("iPhone", "iPad"))
            selected = device.get("state") == "Booted" and phone if requested == "simulator" else device.get("udid") == requested
            if device.get("isAvailable") and selected:
                matches.append(device)
    if not matches:
        if requested == "simulator":
            raise ValueError("Boot an iOS simulator in Xcode, or set IOS_DEVICE to its UDID.")
        return None
    if len(matches) != 1:
        raise ValueError("Multiple booted simulators: set IOS_DEVICE to the desired simulator UDID.")
    device = matches[0]
    # simctl also lists watchOS and other runtimes; this app only targets iOS.
    if not device.get("deviceTypeIdentifier", "").split(".")[-1].startswith(("iPhone", "iPad")):
        raise ValueError("Select an iPhone or iPad simulator.")
    return device


def development_teams():
    identities = subprocess.check_output(["security", "find-identity", "-v", "-p", "codesigning"], text=True)
    valid = set(re.findall(r'^\s*\d+\) ([0-9A-F]{40}) "(?:Apple Development|iPhone Developer):', identities, re.M))
    if not valid:
        return set()
    teams = set()
    for kind in ("Apple Development", "iPhone Developer"):
        result = subprocess.run(["security", "find-certificate", "-a", "-c", kind, "-p"], capture_output=True)
        if result.returncode not in (0, 44):
            raise ValueError("Could not read development certificates from the login keychain.")
        for certificate in re.findall(rb"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", result.stdout, re.S):
            der = subprocess.check_output(["openssl", "x509", "-outform", "DER"], input=certificate)
            if hashlib.sha1(der).hexdigest().upper() not in valid:
                continue
            subject = subprocess.check_output(["openssl", "x509", "-noout", "-subject", "-nameopt", "sep_multiline"], input=certificate).decode()
            teams.update(re.findall(r"^\s*OU\s*=\s*([A-Z0-9]{10})\s*$", subject, re.M))
    return teams


def choose_team(teams, requested, configured):
    if requested:
        if not re.fullmatch(r"[A-Z0-9]{10}", requested):
            raise ValueError("IOS_TEAM_ID must be a ten-character Apple development team ID.")
        return requested
    if len(teams) == 1:
        return next(iter(teams))
    if configured and (not teams or configured in teams):
        # Xcode can create a missing development certificate for the project's existing team.
        return configured
    if not teams:
        raise ValueError("No development team found. Add your Apple account in Xcode and set IOS_TEAM_ID.")
    raise ValueError("Multiple development teams: set IOS_TEAM_ID to " + ", ".join(sorted(teams)))


def resolve_device(requested):
    if requested:
        simulators = json.loads(subprocess.check_output(simctl_argv() + [ "list", "devices", "--json"], text=True))
        simulator = choose_simulator(simulators, requested)
        if simulator:
            if simulator["state"] != "Booted":
                subprocess.check_call(simctl_argv() + [ "boot", simulator["udid"]])
            subprocess.check_call(simctl_argv() + [ "bootstatus", simulator["udid"], "-b"])
            return "iphonesimulator", simulator["udid"]
    with tempfile.TemporaryDirectory(prefix="agentpack-app-ios-device-") as directory:
        output = Path(directory) / "devices.json"
        subprocess.check_call(["xcrun", "devicectl", "list", "devices", "--timeout", "30", "--json-output", str(output)], stdout=subprocess.DEVNULL)
        return "iphoneos", choose_phone(json.loads(output.read_text()), requested)


def simulator_entitlements(build_root, bundle_id):
    # Xcode copies the Rust executable, so its usual simulated entitlements link step never runs.
    directory = build_root / "ios-simulator-entitlements"
    directory.mkdir(parents=True, exist_ok=True)
    xml = directory / f"{bundle_id}.plist"
    der = xml.with_suffix(".der")
    contents = plistlib.dumps({"application-identifier": f"0000000000.{bundle_id}"})
    changed = not xml.is_file() or xml.read_bytes() != contents
    if changed:
        xml.write_bytes(contents)
    if changed or not der.is_file():
        subprocess.check_call(["/usr/bin/derq", "query", "-f", "xml", "-i", str(xml), "-o", str(der), "--raw"])
    flags = ["--"]
    for section, path in (("__entitlements", xml), ("__ents_der", der)):
        flags.extend(["-C", f"link-arg=-Wl,-sectcreate,__TEXT,{section}", "-C", "link-arg=-Xlinker", "-C", f"link-arg={path}"])
    return flags


def rust_executable(sdk, profile, aps_environment="development", counting=False, bundle_id=BUNDLE_ID):
    if not (ROOT / "pxui/Cargo.toml").is_file():
        subprocess.check_call(["git", "submodule", "update", "--init", "pxui"])
    target = TARGETS[sdk]
    installed = subprocess.check_output(["rustup", "target", "list", "--installed"], text=True).splitlines()
    if target not in installed:
        subprocess.check_call(["rustup", "target", "add", target])
    build_root = target_root()
    sdl = build_root / f"sdl-{sdk}"
    archive = sdl / "lib/libSDL3.a"
    inputs = [ROOT / "pxui/packaging/build-sdl-ios.sh", ROOT / "pxui/packaging/sdl3.lock"]
    if not archive.is_file() or any(path.stat().st_mtime > archive.stat().st_mtime for path in inputs):
        subprocess.check_call([str(inputs[0]), sdk, str(build_root)])
    print(f"Building full Rust Agentpack ({profile}, {sdk})", flush=True)
    features = "pxui/static,fixtures" if profile == "debug" else "pxui/static"
    if counting:
        features += ",counting"
    command = ["cargo", "build", "--locked", "--manifest-path", str(ROOT / "rustlibs/Cargo.toml"), "-p", "app_bin", "--bin", "agentpack-app", "--features", features, "--target", target]
    ships = sdk == "iphoneos" and profile == "release"
    # The shipped app uses the desktop app's size-tuned profile.
    cargo_profile = "app" if ships else profile
    if profile == "release":
        command.extend(["--profile", cargo_profile])
    if sdk == "iphonesimulator":
        command[1] = "rustc"
        command.extend(simulator_entitlements(build_root, bundle_id))
    subprocess.check_call(command,
                          env=dict(os.environ, SDL3_DIR=str(sdl), IPHONEOS_DEPLOYMENT_TARGET="18.0", CARGO_TARGET_DIR=str(build_root),
                                   AGENTPACK_APS_ENVIRONMENT=aps_environment if sdk == "iphoneos" else "",
                                   RUSTUP_TOOLCHAIN="1.99.1"))
    binary = build_root / target / cargo_profile / "agentpack-app"
    if ships:
        verify_executable_size(binary)
    return binary


def verify_executable_size(binary):
    limits = (ROOT / "scripts/app-size-budget.txt").read_text().splitlines()
    budgets = [line.split()[1] for line in limits if line.split()[:1] == ["ios-arm64"]]
    if len(budgets) != 1 or not re.fullmatch(r"pending|[1-9][0-9]*", budgets[0]):
        raise ValueError("Invalid ios-arm64 executable budget in scripts/app-size-budget.txt.")
    with tempfile.TemporaryDirectory(prefix="agentpack-ios-size-") as directory:
        stripped = Path(directory) / binary.name
        subprocess.check_call(["xcrun", "strip", "-S", "-x", "-o", str(stripped), str(binary)])
        size = stripped.stat().st_size
    budget = budgets[0]
    if budget == "pending":
        raise ValueError(f"Stripped iOS executable size {size} bytes. Record the ios-arm64 budget from the reference Mac measurement in scripts/app-size-budget.txt before releasing.")
    if size > int(budget):
        raise ValueError(f"Stripped iOS executable exceeds ios-arm64 budget: {size} > {budget} bytes.")
    print(f"Stripped iOS executable size {size} / {budget} bytes (ios-arm64)", flush=True)


def build(sdk, profile, bundle_id, device=None, team=None, counting=False):
    binary = rust_executable(sdk, profile, counting=counting, bundle_id=bundle_id)
    configuration = "Release" if profile == "release" else "Debug"
    derived = target_root() / "ios"
    destination = "generic/platform=iOS Simulator" if sdk == "iphonesimulator" else (
        f"id={device}" if device else "generic/platform=iOS"
    )
    command = ["xcodebuild", "-project", str(PROJECT), "-scheme", "Agentpack", "-configuration", configuration,
               "-sdk", sdk, "-destination", destination,
               "-destination-timeout", "30", "-derivedDataPath", str(derived),
               f"AGENTPACK_RUST_EXECUTABLE={binary}", f"PRODUCT_BUNDLE_IDENTIFIER={bundle_id}"]
    if team:
        command += [f"DEVELOPMENT_TEAM={team}", "CODE_SIGN_STYLE=Automatic", "CODE_SIGN_IDENTITY=Apple Development",
                    "-allowProvisioningUpdates", "-allowProvisioningDeviceRegistration"]
    else:
        command += ["CODE_SIGN_IDENTITY=-"] if sdk == "iphonesimulator" else ["CODE_SIGNING_ALLOWED=NO"]
    products = derived / "Build/Products" / f"{configuration}-{sdk}"
    if sdk == "iphoneos" and not team:
        # An unsigned build must not inherit a previous run's signature or provisioning profile.
        products = products.with_name(products.name + "-unsigned")
        command += [f"CONFIGURATION_BUILD_DIR={products}"]
    subprocess.check_call(command + ["build"])
    bundle = products / "Agentpack.app"
    verify_bundle(bundle, binary, sdk, bundle_id, signed=sdk == "iphonesimulator" or team is not None)
    if sdk == "iphoneos" and team:
        verify_push_environment(bundle, "development")
    print(f"{'Signed' if sdk == 'iphonesimulator' or team else 'Unsigned'} full Rust app: {bundle}", flush=True)
    return bundle


def api_key_flags():
    """xcodebuild's App Store Connect API key flags, from ASC_KEY_ID / ASC_ISSUER_ID (and ASC_KEY_PATH)."""
    key_id, issuer = os.environ.get("ASC_KEY_ID"), os.environ.get("ASC_ISSUER_ID")
    if not key_id or not issuer:
        raise ValueError("Set ASC_KEY_ID and ASC_ISSUER_ID for App Store signing and upload.")
    path = Path(os.environ.get("ASC_KEY_PATH", Path.home() / ".appstoreconnect/private_keys" / f"AuthKey_{key_id}.p8"))
    if not path.is_file():
        raise ValueError(f"App Store Connect key not found: {path}")
    return ["-authenticationKeyPath", str(path), "-authenticationKeyID", key_id, "-authenticationKeyIssuerID", issuer]


def archive(bundle_id, version, build_number, upload):
    """App Store archive of the release executable, exported for App Store Connect (uploaded when asked)."""
    if not re.fullmatch(r"\d+(\.\d+){1,2}", version) or not re.fullmatch(r"\d+(\.\d+){0,2}", build_number):
        raise ValueError("--marketing-version must be like 1.2.3 and --build-number like 42.")
    configured = re.search(r"^DEVELOPMENT_TEAM\s*=\s*([A-Z0-9]{10})\s*$", (PROJECT.parent / "Agentpack.xcconfig").read_text(), re.M)
    if not configured:
        raise ValueError("ios/Agentpack.xcconfig has no DEVELOPMENT_TEAM.")
    team, auth = configured[1], api_key_flags()
    binary = rust_executable("iphoneos", "release", "production")
    path = target_root() / "ios" / f"Agentpack-{version}-{build_number}.xcarchive"
    subprocess.check_call(["xcodebuild", "-project", str(PROJECT), "-scheme", "Agentpack", "-configuration", "Release",
                           "-sdk", "iphoneos", "-destination", "generic/platform=iOS", "-derivedDataPath", str(target_root() / "ios"),
                           "-archivePath", str(path), f"AGENTPACK_RUST_EXECUTABLE={binary}", f"PRODUCT_BUNDLE_IDENTIFIER={bundle_id}",
                           f"DEVELOPMENT_TEAM={team}", "CODE_SIGN_STYLE=Automatic", "AGENTPACK_APS_ENVIRONMENT=production", f"MARKETING_VERSION={version}",
                           f"CURRENT_PROJECT_VERSION={build_number}", "-allowProvisioningUpdates"] + auth + ["archive"])
    app = path / "Products/Applications/Agentpack.app"
    verify_bundle(app, binary, "iphoneos", bundle_id, signed=True)
    with (app / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    if (info["CFBundleShortVersionString"], info["CFBundleVersion"]) != (version, build_number):
        raise ValueError("The archived app does not carry the requested version and build number.")
    with tempfile.TemporaryDirectory(prefix="agentpack-app-export-") as directory:
        options = Path(directory) / "ExportOptions.plist"
        export = target_root() / "ios" / f"Agentpack-{version}-{build_number}-export"
        # Xcode packages the IPA with rsync from PATH; Homebrew's rsync 3.x rejects its options ("Copy failed").
        system_first = "/usr/bin:/bin:/usr/sbin:/sbin:" + os.environ.get("PATH", "")
        # The archive is signed for development; exporting signs it for the store, so the exported app is checked before the upload.
        for destination in ("export", "upload") if upload else ("export",):
            options.write_bytes(plistlib.dumps({"method": "app-store-connect", "teamID": team, "signingStyle": "automatic",
                                                "destination": destination, "uploadSymbols": True,
                                                "manageAppVersionAndBuildNumber": False}))
            subprocess.check_call(["xcodebuild", "-exportArchive", "-archivePath", str(path), "-exportPath", str(export),
                                   "-exportOptionsPlist", str(options), "-allowProvisioningUpdates"] + auth,
                                  env=dict(os.environ, PATH=system_first))
            if destination == "export":
                subprocess.check_call(["ditto", "-x", "-k", str(export / "Agentpack.ipa"), directory])
                verify_push_environment(Path(directory) / "Payload/Agentpack.app", "production")
    print(f"{'Uploaded' if upload else 'Exported'} {bundle_id} {version} ({build_number}): {export}", flush=True)


def verify_push_environment(bundle, expected):
    signature = plistlib.loads(subprocess.check_output(["codesign", "-d", "--entitlements", "-", "--xml", str(bundle)]))
    profile = plistlib.loads(subprocess.check_output(["security", "cms", "-D", "-i", str(bundle / "embedded.mobileprovision")]))
    if signature.get("aps-environment") != expected or profile["Entitlements"].get("aps-environment") != expected:
        raise ValueError(f"The signed app and embedded profile must enable {expected} APNs.")


def verify_bundle(bundle, binary, sdk, bundle_id, signed):
    with (bundle / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    if info["CFBundleIdentifier"] != bundle_id or info["MinimumOSVersion"] != "18.0":
        raise ValueError("Packaged app identity or deployment floor is incorrect.")
    if info.get("ITSAppUsesNonExemptEncryption") is not False:
        raise ValueError("ITSAppUsesNonExemptEncryption must be false.")
    executable = bundle / info["CFBundleExecutable"]
    expected_uuid = subprocess.check_output(["xcrun", "dwarfdump", "--uuid", str(binary)], text=True).splitlines()
    actual_uuid = subprocess.check_output(["xcrun", "dwarfdump", "--uuid", str(executable)], text=True).splitlines()
    if [line.split()[:3] for line in expected_uuid] != [line.split()[:3] for line in actual_uuid] or not actual_uuid:
        raise ValueError("The bundle does not contain the built Rust Agentpack executable.")
    subprocess.check_call(["xcrun", "lipo", "-verify_arch", "arm64", str(executable)])
    platform = "IOS" if sdk == "iphoneos" else "IOSSIMULATOR"
    metadata = subprocess.check_output(["xcrun", "vtool", "-show-build", str(executable)], text=True)
    if not re.search(rf"^\s*platform {platform}$", metadata, re.M) or not re.search(r"^\s*minos 18\.0$", metadata, re.M):
        raise ValueError("The Rust executable has the wrong iOS platform or deployment floor.")
    dependencies = subprocess.check_output(["xcrun", "otool", "-L", str(executable)], text=True).splitlines()[1:]
    if any(not line.strip().startswith(("/System/Library/", "/usr/lib/")) for line in dependencies):
        raise ValueError("The iOS app must statically include pxui/SDL and only link system dylibs.")
    if not (bundle / "PrivacyInfo.xcprivacy").is_file() or not info.get("CFBundleIcons"):
        raise ValueError("The app is missing its privacy manifest or app icon.")
    if signed:
        subprocess.check_call(["codesign", "--verify", "--deep", "--strict", str(bundle)])
    if signed and sdk == "iphoneos" and not (bundle / "embedded.mobileprovision").is_file():
        raise ValueError("The device app has no embedded provisioning profile.")


def main():
    before, separator, application_args = sys.argv[1:], False, []
    if "--" in before:
        split = before.index("--")
        before, application_args, separator = before[:split], before[split + 1:], True
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("build", "run", "archive"))
    parser.add_argument("--profile", choices=("debug", "release"), default="release")
    parser.add_argument("--sdk", choices=TARGETS, help="SDK for build; run chooses the destination SDK", default=os.environ.get("IOS_SDK", "iphoneos"))
    parser.add_argument("--device", default=os.environ.get("IOS_DEVICE"))
    parser.add_argument("--team", help="Development team for a physical device run", default=os.environ.get("IOS_TEAM_ID"))
    parser.add_argument("--bundle-id", default=os.environ.get("IOS_BUNDLE_ID", BUNDLE_ID))
    parser.add_argument("--distribution", choices=("app-store",), help="Release mode for archive: App Store Connect signing")
    parser.add_argument("--marketing-version", help="CFBundleShortVersionString for archive")
    parser.add_argument("--build-number", help="CFBundleVersion for archive; above every uploaded build")
    parser.add_argument("--counting", action="store_true", help="Build the development long-chat performance probe")
    parser.add_argument("--upload", action="store_true", help="Upload the exported archive to App Store Connect")
    args = parser.parse_args(before)
    release = args.action == "archive"
    if release and args.counting:
        parser.error("--counting is only available for development builds.")
    if release != (args.distribution == "app-store"):
        parser.error("archive requires --distribution app-store, and --distribution applies only to archive.")
    if release and not (args.marketing_version and args.build_number):
        parser.error("archive requires --marketing-version and --build-number.")
    if args.sdk not in TARGETS:
        parser.error("IOS_SDK must be iphoneos or iphonesimulator.")
    if not re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", args.bundle_id):
        parser.error("Invalid bundle identifier.")
    if separator and args.action != "run":
        parser.error("Application arguments after -- require run.")
    if sys.platform != "darwin":
        parser.error("iOS builds require a Mac with full Xcode selected by xcode-select.")
    os.chdir(ROOT)
    if release:
        archive(args.bundle_id, args.marketing_version, args.build_number, args.upload)
        return
    device = team = None
    sdk = args.sdk
    if args.action == "run":
        sdk, device = resolve_device(args.device)
        if sdk == "iphoneos":
            configured = re.search(r"^DEVELOPMENT_TEAM\s*=\s*([A-Z0-9]{10})\s*$", (ROOT / "ios/Agentpack.xcconfig").read_text(), re.M)
            team = choose_team(development_teams(), args.team, configured[1] if configured else None)
            print(f"Signing for team {team}; destination {device}", flush=True)
    bundle = build(sdk, args.profile, args.bundle_id, device, team, counting=args.counting)
    if args.action == "run":
        if sdk == "iphonesimulator":
            subprocess.check_call(simctl_argv() + [ "install", device, str(bundle)])
            console = ["--console-pty"] if args.counting else []
            launch = simctl_argv() + ["launch", "--terminate-running-process"] + console + [device, args.bundle_id] + application_args
            if args.counting and "--performance-long-chat" in application_args:
                # simctl can exit successfully even when the app fails its performance gate.
                result = subprocess.run(launch, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                print(result.stdout, end="", flush=True)
                result.check_returncode()
                if "PERF long-chat passed" not in result.stdout.splitlines():
                    raise ValueError("The simulator long-chat probe did not pass.")
            else:
                subprocess.check_call(launch)
        else:
            subprocess.check_call(["xcrun", "devicectl", "device", "install", "app", "--device", device, "--timeout", "60", str(bundle)])
            subprocess.check_call(["xcrun", "devicectl", "device", "process", "launch", "--device", device, "--timeout", "30", "--terminate-existing", args.bundle_id, "--"] + application_args)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        print(f"Agentpack iOS: {error}", file=sys.stderr)
        sys.exit(1)
