# Reads Agentpack.app as a gzipped tar and puts it in /Applications, keeping the app it replaces in ~/.ap-app-prev.
set -eu
app=/Applications/Agentpack.app
new=$HOME/.ap-app-new
rm -rf "$new"
mkdir -m 700 "$new"
tar xzf - -C "$new"
[ "$(defaults read "$new/Agentpack.app/Contents/Info" CFBundleIdentifier)" = space.microapps.agentpack ]
codesign --verify --deep "$new/Agentpack.app"
if [ -d "$app" ]; then
    rm -rf "$HOME/.ap-app-prev"
    mkdir -m 700 "$HOME/.ap-app-prev"
    mv "$app" "$HOME/.ap-app-prev/"
fi
mv "$new/Agentpack.app" "$app" || { mv "$HOME/.ap-app-prev/Agentpack.app" "$app"; exit 1; }
rmdir "$new"
