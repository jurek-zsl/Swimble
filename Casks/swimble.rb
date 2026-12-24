# `version` and `sha256` are written by scripts/build_release.sh.
cask "swimble" do
  version "1.7.0"
  sha256 "0198af4bf55aa598ebda53a9bd6b8c32ae815f521bb3af01101f92fd8d2cbdd3"

  url "https://github.com/jurek-zsl/Swimble/releases/download/v#{version}/Swimble-#{version}.dmg"
  name "Swimble"
  desc "Voice chat client for Mumble servers"
  homepage "https://github.com/jurek-zsl/Swimble"

  livecheck do
    url :url
    strategy :github_latest
  end

  auto_updates true
  depends_on macos: :tahoe

  app "Swimble.app"
  binary "#{appdir}/Swimble.app/Contents/MacOS/swimble-rpc"

  zap trash: [
    "~/Library/Application Support/Swimble",
    "~/Library/Containers/com.swimble.Swimble.Widgets",
    "~/Library/Group Containers/*.com.swimble.Swimble",
    "~/Library/Preferences/com.swimble.Swimble.plist",
  ]
end
