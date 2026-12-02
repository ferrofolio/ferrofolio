from infrastructure.repository.db.versions.genesis import Genesis

# The migrations applied to a database, in order. Each is recorded by name in the
# migrations table, together with a version number counted from 0.
#
# Ferrofolio starts with a single genesis migration that creates the whole schema.
# A later schema change is a new migration appended here and named
# "ferrofolio:<n>_<topic>", with n counting on from the genesis (0). A merged
# migration is never edited.
versions = [
    Genesis(),
]
