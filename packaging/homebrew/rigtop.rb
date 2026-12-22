# Homebrew formula for rigtop, installed from the release binaries.
# Kept here and copied to https://github.com/akivajp/homebrew-tap for each
# release (version, URLs and sha256 from SHA256SUMS).
class Rigtop < Formula
  desc "System monitor for workstations, laptops and NAS (terminal UI and native GUI)"
  homepage "https://github.com/akivajp/rigtop"
  version "0.39.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    # Release builds exist for Apple Silicon only.
    depends_on arch: :arm64

    url "https://github.com/akivajp/rigtop/releases/download/v0.39.0/rigtop-v0.39.0-aarch64-apple-darwin.tar.gz"
    sha256 "28396e7ab35d97e4dda188eba69f4f5dc5cd8766c17d3623287824fb78553cac"
  end

  on_linux do
    on_intel do
      url "https://github.com/akivajp/rigtop/releases/download/v0.39.0/rigtop-v0.39.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "96d256cc32261aa8e964820830045e7f4dcfe6a37e4105005275fcb6cc46cb33"
    end
    on_arm do
      url "https://github.com/akivajp/rigtop/releases/download/v0.39.0/rigtop-v0.39.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "034e6e6b5734730d9a3afafa6c14facefe0fb79d4d4c8aab33ab6e84f54d3475"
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
