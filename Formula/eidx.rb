# Homebrew formula for Everyindex (`eidx`), installed from the prebuilt release tarball.
#
#   brew tap AustinKelsay/everyindex https://github.com/AustinKelsay/everyindex
#   brew install eidx
#
# `scripts/update-formula.sh <tag>` rewrites `url`/`sha256` after each release.
class Eidx < Formula
  desc "Local, private, read-only, agent-first multimodal index"
  homepage "https://github.com/AustinKelsay/everyindex"
  url "https://github.com/AustinKelsay/everyindex/releases/download/v0.1.0/eidx-0.1.0-aarch64-apple-darwin.tar.gz"
  sha256 "7714f33cc597ddd7b56ad09fc552ee5024a258fb547461706ce015b6ec34bc25"
  license "MIT"

  depends_on arch: :arm64
  depends_on :macos
  depends_on "ffmpeg"
  depends_on "poppler"
  depends_on "uv"

  def install
    bin.install "bin/eidx"
    (share/"everyindex").install Dir["share/everyindex/*"]
    zsh_completion.install "share/zsh/site-functions/_eidx"
    bash_completion.install "share/bash-completion/completions/eidx"
    fish_completion.install "share/fish/vendor_completions.d/eidx.fish"
  end

  def caveats
    <<~EOS
      Everyindex indexes Sources in place and never modifies them. Get started with:
        eidx doctor
        eidx source add ~/Desktop --name desktop
        eidx --visual sync
      Apple Photos Sources need Full Disk Access for the eidx binary (System Settings >
      Privacy & Security > Full Disk Access). Optional: `ollama pull clef-flash` for triage
      and `brew install whisper-cpp` for speech transcripts.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/eidx --version")
    assert_match "#compdef eidx", shell_output("#{bin}/eidx completions zsh")
    assert_match "No Catalog", shell_output("#{bin}/eidx --catalog #{testpath}/c.sqlite status")
    refute_path_exists testpath/"c.sqlite"
  end
end
