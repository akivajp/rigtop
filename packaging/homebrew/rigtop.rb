# Homebrew formula for rigtop, installed from the release binaries.
# Kept here and copied to https://github.com/akivajp/homebrew-tap for each
# release (version, URLs and sha256 from SHA256SUMS).
class Rigtop < Formula
  desc "System monitor for workstations, laptops and NAS (terminal UI and native GUI)"
  homepage "https://github.com/akivajp/rigtop"
  version "0.41.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    # Release builds exist for Apple Silicon only.
    depends_on arch: :arm64

    url "https://github.com/akivajp/rigtop/releases/download/v0.41.0/rigtop-v0.41.0-aarch64-apple-darwin.tar.gz"
    sha256 "370e999e6f1561bc8da64a0cc7a8a4bb9dc50b9b3d7a3d03b8cee22349209756"
  end

  on_linux do
    on_intel do
      url "https://github.com/akivajp/rigtop/releases/download/v0.41.0/rigtop-v0.41.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "d9f223a9a1304c1032431eb769b46a5abde97f517c22faee4f0e0bb6d4b1065d"
    end
    on_arm do
      url "https://github.com/akivajp/rigtop/releases/download/v0.41.0/rigtop-v0.41.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "e998c45e94b1d8c919b1fab28dc3979036ef4e7b1a7559f228e54a3b25eb0747"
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
