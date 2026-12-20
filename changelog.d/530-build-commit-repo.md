Fixed
- The C library reports the commit it was built from again in `sb_build_info()`. Release archives from 1.4.0 reported `commit=unknown`, because the build script still expected the repository name from before the move to dsd-toolbox (#530, #531).
