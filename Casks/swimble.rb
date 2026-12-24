# `version` and `sha256` are written by scripts/build_release.sh.
cask "swimble" do
  version "1.8.0"
  sha256 "b4400a8e9885619405adaf9261d9ed6faab9e9122ba25bdc452e10ffdbe61094"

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
