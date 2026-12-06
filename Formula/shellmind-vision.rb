# typed: strict
# frozen_string_literal: true

# Official Homebrew Formula for ShellMind Vision (`shellmind-vision`)
# Verify release provenance with:
#   gh attestation verify <archive> --repo qira-dev/ShellMind-Vision
class ShellmindVision < Formula
  desc "Pure-Rust cross-platform deterministic OS vision, 124-language Gate-0 OCR, SVG parser & A11y MCP platform"
  homepage "https://github.com/qira-dev/ShellMind-Vision"
  version "1.0.1"
  license "Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "535ae90e943ae08207f498df61eac385ac831dea426a1b1d5fe68ad0260644f4"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "d3642b48d5ca1bda0d4bfbbaec570f7ff8acdd7872d785c1cee3976f8e16da5e"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "b0a6030bb051102a28c4376ab02f8cac84e2f5d794969e6465e0f756eac0278b"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "dbab1b559336d2f008a05aa0f0fee518d7f59820792d341940e84dd37e450a50"
    end
  end

  def install
    bin.install "shellmind-vision"
    generate_completions_from_executable(bin/"shellmind-vision", "completions")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/shellmind-vision --version")
    assert_match "shellmind-vision", shell_output("#{bin}/shellmind-vision completions bash")
  end
end
