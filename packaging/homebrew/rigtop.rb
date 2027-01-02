# Homebrew formula for rigtop, installed from the release binaries.
# Kept here and copied to https://github.com/akivajp/homebrew-tap for each
# release (version, URLs and sha256 from SHA256SUMS).
class Rigtop < Formula
  desc "System monitor for workstations, laptops and NAS (terminal UI and native GUI)"
  homepage "https://github.com/akivajp/rigtop"
  version "0.42.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    # Release builds exist for Apple Silicon only.
    depends_on arch: :arm64

    url "https://github.com/akivajp/rigtop/releases/download/v0.42.0/rigtop-v0.42.0-aarch64-apple-darwin.tar.gz"
    sha256 "f0287b1fd96b6a62769dee5d462d051195db962a26716161f4bb01168dd163ca"
  end

  on_linux do
    on_intel do
      url "https://github.com/akivajp/rigtop/releases/download/v0.42.0/rigtop-v0.42.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "e34b06d523e8c5a018fb87dc520f8c3ac8c368aebfedc4a0f3254f1ea92f5cad"
    end
    on_arm do
      url "https://github.com/akivajp/rigtop/releases/download/v0.42.0/rigtop-v0.42.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "ef36d5e0ee1186b55e9a919227fe91263947ff604216894eb8f9c559d791cf62"
    end
  end

  def install
    bin.install "rigtop"
    # The Linux aarch64 build has the terminal UI only.
    bin.install "rigtop-gui" if File.exist?("rigtop-gui")
  end

  def caveats
    <<~EOS
      Update rigtop with `brew upgrade rigtop`; its own update button
      only points there for a Homebrew install.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/rigtop --version")
  end
end
