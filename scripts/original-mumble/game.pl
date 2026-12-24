#!/usr/bin/perl
# Plays a game that reports its position through Mumble Link:
#   game.pl <context> <x> <seconds>
use strict; use warnings;
my ($context, $x, $seconds) = @ARGV;
sub wide { my ($text, $n) = @_; my @c = map { ord } split //, $text; push @c, (0) x ($n - @c); pack "L$n", @c }
my $pose = pack "f9", $x, 0, 0, 0, 0, 1, 0, 1, 0;    # position, front, up
sysopen(my $memory, "/dev/shm/MumbleLink.$<", 0x42, 0600) or die $!;    # O_RDWR | O_CREAT
for my $tick (1 .. $seconds * 50) {
  my $frame = pack("L2", 2, $tick) . $pose . wide("Game", 256) . $pose . wide("me", 256)
    . pack("L", length $context) . pack("a256", $context) . wide("", 2048);
  sysseek $memory, 0, 0; syswrite $memory, $frame;
  select undef, undef, undef, 0.02;
}
