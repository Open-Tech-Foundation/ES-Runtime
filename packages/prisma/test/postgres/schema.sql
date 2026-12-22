-- CreateSchema
CREATE SCHEMA IF NOT EXISTS "public";

-- CreateEnum
CREATE TYPE "Role" AS ENUM ('USER', 'ADMIN');

-- CreateTable
CREATE TABLE "User" (
    "id" SERIAL NOT NULL,
    "email" TEXT NOT NULL,
    "name" TEXT,
    "role" "Role" NOT NULL DEFAULT 'USER',
    "visits" INTEGER NOT NULL DEFAULT 0,
    "created" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,

    CONSTRAINT "User_pkey" PRIMARY KEY ("id")
);

-- CreateTable
CREATE TABLE "Post" (
    "id" SERIAL NOT NULL,
    "title" TEXT NOT NULL,
    "authorId" INTEGER NOT NULL,

    CONSTRAINT "Post_pkey" PRIMARY KEY ("id")
);

-- CreateTable
CREATE TABLE "Tag" (
    "id" SERIAL NOT NULL,
    "name" VARCHAR(8) NOT NULL,

    CONSTRAINT "Tag_pkey" PRIMARY KEY ("id")
);

-- CreateTable
CREATE TABLE "Everything" (
    "id" INTEGER NOT NULL,
    "bool" BOOLEAN,
    "small" SMALLINT,
    "big" BIGINT,
    "oid" OID,
    "float" REAL,
    "double" DOUBLE PRECISION,
    "dec" DECIMAL(65,30),
    "money" MONEY,
    "char" CHAR(4),
    "uuid" UUID,
    "xml" XML,
    "inet" INET,
    "bit" VARBIT,
    "json" JSON,
    "jsonb" JSONB,
    "bytes" BYTEA,
    "ts" TIMESTAMP(3),
    "tstz" TIMESTAMPTZ(6),
    "date" DATE,
    "time" TIME(3),
    "timetz" TIMETZ(3),
    "role" "Role",
    "bools" BOOLEAN[],
    "ints" INTEGER[],
    "bigs" BIGINT[],
    "doubles" DOUBLE PRECISION[],
    "decs" DECIMAL(65,30)[],
    "monies" MONEY[],
    "strings" TEXT[],
    "chars" CHAR(4)[],
    "uuids" UUID[],
    "inets" INET[],
    "jsons" JSONB[],
    "bytesList" BYTEA[],
    "tss" TIMESTAMP(3)[],
    "tstzs" TIMESTAMPTZ(6)[],
    "dates" DATE[],
    "times" TIME(3)[],
    "roles" "Role"[],

    CONSTRAINT "Everything_pkey" PRIMARY KEY ("id")
);

-- CreateTable
CREATE TABLE "_PostToTag" (
    "A" INTEGER NOT NULL,
    "B" INTEGER NOT NULL,

    CONSTRAINT "_PostToTag_AB_pkey" PRIMARY KEY ("A","B")
);

-- CreateIndex
CREATE UNIQUE INDEX "User_email_key" ON "User"("email");

-- CreateIndex
CREATE UNIQUE INDEX "Post_authorId_title_key" ON "Post"("authorId", "title");

-- CreateIndex
CREATE UNIQUE INDEX "Tag_name_key" ON "Tag"("name");

-- CreateIndex
CREATE INDEX "_PostToTag_B_index" ON "_PostToTag"("B");

-- AddForeignKey
ALTER TABLE "Post" ADD CONSTRAINT "Post_authorId_fkey" FOREIGN KEY ("authorId") REFERENCES "User"("id") ON DELETE RESTRICT ON UPDATE CASCADE;

-- AddForeignKey
ALTER TABLE "_PostToTag" ADD CONSTRAINT "_PostToTag_A_fkey" FOREIGN KEY ("A") REFERENCES "Post"("id") ON DELETE CASCADE ON UPDATE CASCADE;

-- AddForeignKey
ALTER TABLE "_PostToTag" ADD CONSTRAINT "_PostToTag_B_fkey" FOREIGN KEY ("B") REFERENCES "Tag"("id") ON DELETE CASCADE ON UPDATE CASCADE;

