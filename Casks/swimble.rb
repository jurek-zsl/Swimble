# `version` and `sha256` are written by scripts/build_release.sh.
cask "swimble" do
  version "1.8.1"
  sha256 "72d7ed75b05a7c5c38dbffbca65fa8f84f374982c5288bd1860041fb7e88c3b8"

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
