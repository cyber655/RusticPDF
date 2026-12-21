# Shows how far Cargo is, for logs like the ones on GitHub: a line with a bar
# every 5 percent instead of one line per crate. Everything else passes through.
#   cargo build 2>&1 | perl .github/progress.pl
# Cargo only counts there with CARGO_TERM_PROGRESS_WHEN=always and a
# CARGO_TERM_PROGRESS_WIDTH.
use strict;
use warnings;

$| = 1;
my ($start, $shown, $rest) = (time, -1, '');

sub show {
    my ($line) = @_;
    $line =~ s/\e\[K//g;
    if ($line =~ m{^\s*Building \[.*?\]\s+(\d+)/(\d+)}) {
        my $percent = $2 ? int(100 * $1 / $2) : 0;
        my $step = int($percent / 5);
        $shown = -1 if $step < $shown; # The next build of the same command.
        return if $step == $shown;
        $shown = $step;
        my $seconds = time - $start;
        printf "[%-20s] %3d%%  %d of %d  after %d:%02d min\n",
            '#' x $step, $percent, $1, $2, int($seconds / 60), $seconds % 60;
        return;
    }
    return if $line =~ /^\s*(Compiling|Checking|Downloaded) \S+ v/;
    print "$line\n";
}

# Read in pieces, because Cargo ends the lines of its bar with \r and not \n.
while (sysread STDIN, my $piece, 65536) {
    $rest .= $piece;
    while ($rest =~ s/^([^\r\n]*)(\r\n|\r(?!\z)|\n)//) {
        my ($line, $end) = ($1, $2);
        show($line) if $line =~ /\S/ || $end ne "\r";
    }
}
show($rest) if $rest =~ /\S/;
